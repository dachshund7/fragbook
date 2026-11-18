use crate::demo::{Demo, read_demo};

#[test]
fn test_demo_loading() {
    use crate::demo::{DemoEvent, DemoEventType, read_demo_paths_in_directory};

    let demo_paths =
        read_demo_paths_in_directory("src/tests/data/demos").expect("Failed to read directory");

    // Out of the four directory entries with the `.dem` extension,
    // one is a directory and should be ignored.
    assert_eq!(demo_paths.len(), 3);

    let demos = demo_paths
        .iter()
        .filter_map(|demo_path| read_demo(demo_path).ok())
        .collect::<Vec<Demo>>();

    // Only one of the four entries in the directory is a valid demo.
    // The other entries should not end up in `demos`,
    // and they should only produce a warn message and no panic.
    // Note: The logger is not initialized in the test environment and thus no message is logged.
    assert_eq!(demos.len(), 1);

    let demo = &demos[0];

    assert_eq!(demo.name, "test_demo");
    assert_eq!(demo.filesize, 56_583_563);
    assert_eq!(demo.server_name, "kroket.fakkelbrigade.eu:27115".to_owned());
    assert_eq!(demo.client_name, "Narcha".to_owned());
    assert_eq!(demo.map_name, "cp_process_f5".to_owned());
    assert_eq!(demo.num_ticks, 182_206);
    assert_eq!(
        demo.events,
        vec![DemoEvent {
            name: DemoEventType::Bookmark,
            value: "New bookmark".to_owned(),
            tick: 0,
        }]
    );
    assert_eq!(demo.tags, vec!["test"]);
}

#[test]
fn test_json_read_and_write() {
    use crate::demo::{read_events_and_tags, write_events_and_tags};
    use std::path::Path;

    let json_path_old = Path::new("src/tests/data/demos/test_demo.json");
    let json_path_new = Path::new("src/tests/data/demos/tmp_out.json");

    let (events, tags) = read_events_and_tags(json_path_old);
    write_events_and_tags(json_path_new, &events, &tags).expect("Writing JSON file failed");

    let old_file_content = std::fs::read(json_path_old).expect("Failed to read old file");
    let new_file_content = std::fs::read(json_path_new).expect("Failed to read new file");

    assert_eq!(old_file_content, new_file_content);

    std::fs::remove_file(json_path_new).unwrap();
}

#[test]
fn test_demo_paths_keep_dots_in_names() {
    use crate::demo::read_demo_paths_in_directory;

    let dir = tempfile::tempdir().unwrap();
    for name in ["match v1.2.dem", "plain.dem", "notes.txt"] {
        std::fs::write(dir.path().join(name), b"").unwrap();
    }
    std::fs::create_dir(dir.path().join("folder.dem")).unwrap();

    let mut demo_paths = read_demo_paths_in_directory(dir.path().to_str().unwrap()).unwrap();
    demo_paths.sort();

    let expected = ["match v1.2.dem", "plain.dem"].map(|name| {
        let path = dir.path().join(name);
        path.into_os_string().into_string().unwrap()
    });
    assert_eq!(demo_paths, expected);
}
