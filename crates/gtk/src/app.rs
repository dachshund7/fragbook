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

    // Each launch is a process of its own, as a `.dem` opened from the file manager starts one.
    // The caches and the settings are made for several instances.
    let gtk_app = adw::Application::builder()
        .application_id(paths::APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    gtk_app.set_accels_for_action("win.settings", &["<Control>comma"]);
    // One window, so closing it quits, through its close request that keeps its size
    gtk_app.set_accels_for_action("window.close", &["<Control>w", "<Control>q"]);
    let state: State = Rc::new(RefCell::new(None));
    let file = RefCell::new(args.file.map(|file| file.to_string_lossy().into_owned()));
    gtk_app.connect_activate({
        let state = Rc::clone(&state);
        let services = Rc::clone(&services);
        move |gtk_app| {
            if let Some(running) = &*state.borrow() {
                running.ui.present();
                return;
            }
            start(gtk_app, &services, file.take(), &state);
        }
    });

    // GApplication would refuse the file argument, which clap has read
    let code = gtk_app.run_with_args::<&str>(&[]);

    // The services write the settings changes still queued when they're dropped, which needs
    // the views' references to them gone
    drop(state.borrow_mut().take());
    drop(services);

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
    let settings_path = settings::default_path().map_err(|error| error.to_string())?;

    Services::start(&cache_dir, settings_path).map_err(|error| error.to_string())
}

fn start(gtk_app: &adw::Application, services: &Rc<Services>, file: Option<String>, state: &State) {
    let (sender, receiver) = async_channel::unbounded();

    let settings = services.settings();
    let context = Context {
        settings: settings.borrow().clone(),
        rcon: services.rcon_status().borrow().clone(),
        pause: *services.analysis_pause().borrow(),
        progress: *services.progress().borrow(),
    };
    let first_launch = services.is_first_launch().then(find_first_launch);
    let (app, effects) = screens::App::new(context, file, first_launch, Instant::now());

    forward(services, settings, &sender, Msg::Settings);
    forward(services, services.rcon_status(), &sender, Msg::RconStatus);
    forward(services, services.analysis_pause(), &sender, Msg::Pause);
    forward(services, services.progress(), &sender, Msg::Progress);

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
    if log::log_enabled!(target: "msg", log::Level::Trace) {
        match &msg {
            // They hold the RCON password
            Msg::Settings(_) => log::trace!(target: "msg", "Settings(…)"),
            Msg::ChangeSettings(settings::SettingsChange::RconPassword(_)) => {
                log::trace!(target: "msg", "ChangeSettings(RconPassword(…))");
            }
            msg => log::trace!(target: "msg", "{msg:?}"),
        }
    }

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
