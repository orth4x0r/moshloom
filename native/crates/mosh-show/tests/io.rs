//! Project files: a RON round trip, a schema check and a missing file.

mod common;

use common::*;
use mosh_core::{
    ArrClip, EffectKind, EffectSlot, FollowAction, LaunchQuantize, ShowMode, SigChange,
};

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(dir).unwrap();
    dir.join(name)
}

fn full_project() -> mosh_core::Project {
    let mut a = following(1, FollowAction::RandomProcedural);
    a.react_to_events = true;
    a.effects = vec![EffectSlot { kind: EffectKind::Mosh, amount: 0.75, param: 0.5 }];
    a.params.palette = 7;
    a.transition_in = mosh_core::Transition { kind: mosh_core::TransitionKind::Melt, beats: 2.0 };

    let mut p = project(
        ShowMode::Autopilot,
        vec![a, clip(2)],
        grid(&[&[Some(1), Some(2)], &[Some(2), None]], LaunchQuantize::Phrase),
    );
    p.presets.push(preset("look", "fluid", [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8], 42));
    p.arrangement.songs = vec![song("one", 0.0), song("two", 64.0)];
    p.arrangement.sig_map = vec![SigChange { ppq: 0.0, num: 4, den: 4 }, SigChange { ppq: 32.0, num: 3, den: 4 }];
    p.arrangement.lanes = vec![
        vec![ArrClip { clip: 1, start_ppq: 0.0, end_ppq: 32.0 }, ArrClip { clip: 2, start_ppq: 32.0, end_ppq: 64.0 }],
        vec![ArrClip { clip: 2, start_ppq: 8.0, end_ppq: 16.0 }],
    ];
    p
}

#[test]
fn project_roundtrip_ron() {
    let p = full_project();
    let path = tmp("roundtrip.ron");
    mosh_show::io::save(&p, &path).expect("save");
    let q = mosh_show::io::load(&path).expect("load");
    assert_eq!(p, q, "the project changed on the way through RON");
}

/// An empty folder of its own, so a test can list everything a save left behind.
fn fresh_dir(name: &str) -> std::path::PathBuf {
    let dir = tmp(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn names_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn save_replaces_the_file_and_never_rewrites_it_in_place() {
    use std::io::Read;

    let dir = fresh_dir("save-replaces");
    let path = dir.join("show.ron");
    let old = full_project();
    mosh_show::io::save(&old, &path).expect("first save");
    let old_text = std::fs::read_to_string(&path).unwrap();

    // A handle on the old file still reads all of it after the save: its bytes were not touched.
    let mut held = std::fs::File::open(&path).unwrap();
    let mut new = full_project();
    new.presets.clear();
    mosh_show::io::save(&new, &path).expect("second save");
    let mut held_text = String::new();
    held.read_to_string(&mut held_text).unwrap();

    assert!(held_text == old_text, "the save wrote over the old file in place");
    assert_eq!(mosh_show::io::load(&path).expect("load"), new);
    assert_eq!(names_in(&dir), ["show.ron"]);
}

/// Another program holds the file open without allowing it to be replaced, so the save gets as far
/// as the rename and fails there.
#[cfg(windows)]
#[test]
fn failed_save_keeps_the_old_file_and_leaves_no_temporary() {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARE_READ_WRITE: u32 = 0x1 | 0x2;

    let dir = fresh_dir("save-fails");
    let path = dir.join("show.ron");
    let old = full_project();
    mosh_show::io::save(&old, &path).expect("first save");

    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ_WRITE)
        .open(&path)
        .unwrap();
    let mut new = full_project();
    new.presets.clear();
    match mosh_show::io::save(&new, &path) {
        Err(mosh_show::ShowError::Io(_)) => {}
        other => panic!("expected an io error, got {other:?}"),
    }
    drop(held);

    assert_eq!(mosh_show::io::load(&path).expect("the old show still loads"), old);
    assert_eq!(names_in(&dir), ["show.ron"]);
}

#[test]
fn read_only_file_is_refused_and_kept() {
    let dir = tmp("save-read-only");
    let path = dir.join("show.ron");
    let set_read_only = |on: bool| {
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(on);
        std::fs::set_permissions(&path, permissions).unwrap();
    };
    if path.exists() {
        set_read_only(false);
    }
    fresh_dir("save-read-only");
    std::fs::write(&path, "old").unwrap();
    set_read_only(true);

    let error = mosh_show::io::write_atomic(&path, "new").expect_err("the file is read-only");
    let text = std::fs::read_to_string(&path).unwrap();
    set_read_only(false);
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(text, "old");
    assert_eq!(names_in(&dir), ["show.ron"]);
}

#[test]
fn a_folder_in_the_way_is_an_error_and_leaves_no_temporary() {
    let dir = fresh_dir("save-onto-folder");
    let path = dir.join("show.ron");
    std::fs::create_dir(&path).unwrap();
    mosh_show::io::write_atomic(&path, "new").expect_err("a folder cannot be replaced");
    assert!(path.is_dir());
    assert_eq!(names_in(&dir), ["show.ron"]);
}

#[test]
fn simultaneous_saves_do_not_share_a_temporary() {
    let dir = fresh_dir("save-together");
    std::thread::scope(|scope| {
        for index in 0..8 {
            let path = dir.join(format!("{index}.txt"));
            scope.spawn(move || {
                for _ in 0..10 {
                    mosh_show::io::write_atomic(&path, index.to_string()).expect("save");
                }
            });
        }
    });
    assert_eq!(names_in(&dir).len(), 8);
    for index in 0..8 {
        let text = std::fs::read_to_string(dir.join(format!("{index}.txt"))).unwrap();
        assert_eq!(text, index.to_string());
    }
}

/// Making a symlink on Windows needs Developer Mode or an administrator, so without the right this
/// says it skipped.
#[test]
fn saving_through_a_symlink_keeps_the_link() {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as symlink;

    let dir = fresh_dir("save-symlink");
    std::fs::create_dir(dir.join("real")).unwrap();
    let target = dir.join("real").join("show.ron");
    let link = dir.join("link.ron");
    if let Err(error) = symlink(std::path::Path::new("real").join("show.ron"), &link) {
        eprintln!("skipped: cannot create a symlink here ({error})");
        return;
    }
    // Once with nothing at the far end yet, once over the file the first save made.
    for text in ["first", "second"] {
        mosh_show::io::write_atomic(&link, text).expect("save");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), text);
    }
    assert_eq!(names_in(&dir.join("real")), ["show.ron"]);
}

#[test]
fn wrong_schema_is_rejected() {
    let mut p = full_project();
    p.schema = 2;
    let path = tmp("schema2.ron");
    mosh_show::io::save(&p, &path).expect("save");
    match mosh_show::io::load(&path) {
        Err(mosh_show::ShowError::Schema { found, expected }) => {
            assert_eq!((found, expected), (2, mosh_core::PROJECT_SCHEMA));
        }
        other => panic!("expected a schema error, got {other:?}"),
    }
}

#[test]
fn missing_file_is_an_error() {
    let path = tmp("does-not-exist.ron");
    let _ = std::fs::remove_file(&path);
    match mosh_show::io::load(&path) {
        Err(mosh_show::ShowError::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound),
        other => panic!("expected an io error, got {other:?}"),
    }
}

#[test]
fn garbage_is_a_parse_error() {
    let path = tmp("garbage.ron");
    std::fs::write(&path, "this is not ron").unwrap();
    match mosh_show::io::load(&path) {
        Err(mosh_show::ShowError::Ron(_)) => {}
        other => panic!("expected a parse error, got {other:?}"),
    }
}

/// The master chain is saved with the show, and a show saved before there was one opens without.
#[test]
fn the_master_chain_is_saved_and_older_shows_open_without_one() {
    let mut p = full_project();
    let path = tmp("before-the-master-chain.ron");
    mosh_show::io::save(&p, &path).expect("save");
    let text = std::fs::read_to_string(&path).expect("text");
    let older: String = text
        .lines()
        .filter(|line| !line.trim_start().starts_with("master_effects"))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_ne!(older, text, "the field was there to take out");
    std::fs::write(&path, older).expect("an older file");
    assert_eq!(mosh_show::io::load(&path).expect("load"), p);

    let mut device = mosh_core::MasterEffect::new(EffectKind::Mosh);
    device.react = mosh_core::ParamMod { source: mosh_core::AudioModSource::Low, amount: -0.5 };
    p.master_effects = vec![device, mosh_core::MasterEffect::new(EffectKind::Echo)];
    mosh_show::io::save(&p, &path).expect("save");
    assert_eq!(mosh_show::io::load(&path).expect("load"), p);
}
