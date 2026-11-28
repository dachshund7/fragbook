//! Starting the app, and the loop that runs it

use std::{cell::RefCell, path::PathBuf, process::ExitCode, rc::Rc, time::Instant};

use adw::prelude::*;
use async_channel::{Receiver, Sender};
use clap::Parser;
use fragbook_app::{
    screens::{self, Context, FirstLaunch, Msg},
    services::Services,
    settings,
};
use fragbook_core::paths;
use gtk::{gio, glib};
use tokio::sync::watch;

use crate::ui::Ui;

/// A manager for Team Fortress 2 demos
#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// A demo to open
    file: Option<PathBuf>,
}

/// The app's state and its views, while the window is open
struct Running {
    app: screens::App,
    ui: Ui,
}

type State = Rc<RefCell<Option<Running>>>;

pub fn main() -> ExitCode {
    let args = Args::parse();

    match paths::log_dir() {
        Ok(log_dir) => {
            if let Err(error) = fragbook_core::logging::init(&log_dir) {
                eprintln!("Could not log to {}: {error}", log_dir.display());
            }
        }
        Err(error) => eprintln!("Could not log: {error}"),
    }
    log_panics();

    let services = match start_services() {
        Ok(services) => Rc::new(services),
        Err(error) => {
            log::error!("{error}");
            eprintln!("Fragbook could not start: {error}");
            return ExitCode::FAILURE;
        }
    };

    gio::resources_register_include!("fragbook.gresource")
        .expect("the resources are built with the app");

    // X11 takes the window's class from the program name, which should match the `.desktop`
    // file's name, as Wayland's app ID does
    glib::set_prgname(Some(paths::APP_ID));

    // Each launch is a process of its own, as a `.dem` opened from the file manager starts one.
    // The caches and the settings are made for several instances.
    let gtk_app = adw::Application::builder()
        .application_id(paths::APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    gtk_app.set_accels_for_action("win.settings", &["<Control>comma"]);
    gtk_app.set_accels_for_action("win.refresh", &["<Control>r", "F5"]);
    // One window, so closing it quits, through its close request that keeps its size
    gtk_app.set_accels_for_action("window.close", &["<Control>w", "<Control>q"]);
    // The icon X11 window managers show; Wayland's take it from the `.desktop` file. GTK finds it
    // in the resource's `icons/`, so it shows even when the app isn't installed.
    gtk_app.connect_startup(|_gtk_app| {
        gtk::Window::set_default_icon_name(paths::APP_ID);
        crate::pointer::install();
    });
    let state: State = Rc::new(RefCell::new(None));
    let file = RefCell::new(args.file.map(|file| file.to_string_lossy().into_owned()));
    gtk_app.connect_activate({
        let state = Rc::clone(&state);
        // Weak, so that `main` holds the last reference once the views are gone
        let services = Rc::downgrade(&services);
        move |gtk_app| {
            if let Some(running) = &*state.borrow() {
                running.ui.present();
                return;
            }
            if let Some(services) = services.upgrade() {
                start(gtk_app, &services, file.take(), &state);
            }
        }
    });

    quit_on_signals(&gtk_app);

    // GApplication would refuse the file argument, which clap has read
    let program = std::env::args().next().unwrap_or_default();
    let code = gtk_app.run_with_args(&[program]);

    // Dropping the services writes the settings changes still queued, which needs the views'
    // references to them gone
    drop(state.borrow_mut().take());
    match Rc::try_unwrap(services) {
        Ok(services) => drop(services),
        Err(_services) => {
            log::error!("The services outlive the window: settings changes may be lost");
        }
    }

    if code == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Logs a panic, which would otherwise only reach stderr, before the process dies
fn log_panics() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("{info}");
        default_hook(info);
    }));
}

fn start_services() -> Result<Services, String> {
    let cache_dir = paths::cache_dir().map_err(|error| error.to_string())?;
    let data_dir = paths::data_dir().map_err(|error| error.to_string())?;
    let settings_path = settings::default_path().map_err(|error| error.to_string())?;
    // Debug builds keep a library of their own, as they do with the parsed-demo cache: the
    // analysis of each would otherwise be another version to the other. And a play history of
    // their own, so that plays while testing stay out of the real one.
    let (library, plays) = if cfg!(debug_assertions) {
        ("library-dev.db", "plays-dev.db")
    } else {
        ("library.db", "plays.db")
    };

    Services::start(
        &cache_dir,
        &data_dir.join(library),
        &data_dir.join(plays),
        settings_path,
    )
    .map_err(|error| error.to_string())
}

/// Quits on `SIGTERM`, `SIGINT` and `SIGHUP` as on closing the window, so that `main` drops the
/// services: a clip recording then lets TF2 go, rather than leave that to its guard
fn quit_on_signals(gtk_app: &adw::Application) {
    // Linux's numbers: the app is Linux's only
    const SIGHUP: i32 = 1;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;

    for signal in [SIGHUP, SIGINT, SIGTERM] {
        let gtk_app = gtk_app.downgrade();
        glib_unix::unix_signal_add_local(signal, move || {
            if let Some(gtk_app) = gtk_app.upgrade() {
                log::info!("Quitting on signal {signal}");
                // The window keeps its size as it closes
                for window in gtk_app.windows() {
                    window.close();
                }
                gtk_app.quit();
            }
            glib::ControlFlow::Continue
        });
    }
}

fn start(gtk_app: &adw::Application, services: &Rc<Services>, file: Option<String>, state: &State) {
    let (sender, receiver) = async_channel::unbounded();

    // The values read here are seen by these receivers, so the forwarding misses no change
    let mut settings = services.settings();
    let mut rcon = services.rcon_status();
    let mut pause = services.analysis_pause();
    let mut progress = services.progress();
    let mut library = services.library_revision();
    library.borrow_and_update();
    let mut plays = services.plays_revision();
    plays.borrow_and_update();
    let mut clip = services.clip_status();
    let context = Context {
        settings: settings.borrow_and_update().clone(),
        rcon: rcon.borrow_and_update().clone(),
        pause: *pause.borrow_and_update(),
        progress: *progress.borrow_and_update(),
        scanning: false,
        scanned: false,
        clip: clip.borrow_and_update().clone(),
    };
    let first_launch = services.is_first_launch().then(find_first_launch);
    let (app, effects) = screens::App::new(context, file, first_launch, Instant::now());

    forward(services, settings, &sender, Msg::Settings);
    forward(services, rcon, &sender, Msg::RconStatus);
    forward(services, clip, &sender, Msg::Clip);
    forward(services, pause, &sender, Msg::Pause);
    forward(services, progress, &sender, Msg::Progress);
    forward(services, library, &sender, |_revision| Msg::LibraryChanged);
    forward(services, plays, &sender, |_revision| Msg::PlaysChanged);

    let mut ui = Ui::new(gtk_app, Rc::clone(services), sender);
    if let Some(aside) = services.settings_moved_aside() {
        ui.settings_moved_aside(aside);
    }
    ui.render(&app);
    for effect in effects {
        ui.run(effect);
    }
    ui.schedule(app.next_deadline());
    ui.present();

    *state.borrow_mut() = Some(Running { app, ui });
    glib::spawn_future_local(run(Rc::clone(state), receiver));
}

/// What a first launch finds to offer: DemoMan's settings, or else TF2's demo folder
fn find_first_launch() -> FirstLaunch {
    let demoman = fragbook_app::demoman_import::find().and_then(|path| {
        fragbook_app::demoman_import::read(&path)
            .inspect_err(|error| log::error!("{error}"))
            .ok()
    });

    FirstLaunch {
        demoman,
        tf2_demo_dir: settings::tf2_demo_dir(),
    }
}

/// Sends each new value of `receiver` as a message, from the services' runtime
fn forward<T: Clone + Send + Sync + 'static>(
    services: &Services,
    mut receiver: watch::Receiver<T>,
    sender: &Sender<Msg>,
    msg: fn(T) -> Msg,
) {
    let sender = sender.clone();
    services.spawn(async move {
        while receiver.changed().await.is_ok() {
            let value = receiver.borrow_and_update().clone();
            if sender.send(msg(value)).await.is_err() {
                break;
            }
        }
    });
}

/// Updates the app with `msg`, logging it at trace level
fn update(app: &mut screens::App, msg: Msg) -> Vec<screens::Effect> {
    // The RCON password's `Debug` hides it, and a reply's shows its large values by their sizes
    log::trace!(target: "msg", "{msg:?}");

    app.update(msg, Instant::now())
}

/// The loop: updates the app with every message waiting, renders once, then carries out the
/// effects, and sets the timer for the next deadline
async fn run(state: State, receiver: Receiver<Msg>) {
    while let Ok(msg) = receiver.recv().await {
        let mut state = state.borrow_mut();
        let Some(Running { app, ui }) = state.as_mut() else {
            break;
        };
        // Its widgets are going
        if ui.is_closed() {
            break;
        }

        let mut effects = update(app, msg);
        while let Ok(msg) = receiver.try_recv() {
            effects.extend(update(app, msg));
        }
        ui.render(app);
        for effect in effects {
            ui.run(effect);
        }
        ui.schedule(app.next_deadline());
    }
}
