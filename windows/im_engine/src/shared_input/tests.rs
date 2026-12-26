use super::*;
use arc_swap::ArcSwap;
use model_ipc::session_pipe::Endpoint;
use std::{sync::Arc, thread};

fn connection_pair() -> (
    std::sync::MutexGuard<'static, ()>,
    Endpoint,
    Channel,
    Channel,
) {
    // Both tests use the verified path of the test executable as the pipe key.
    static PIPE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = PIPE.lock().unwrap();
    let endpoint = Endpoint::new(&std::env::current_exe().unwrap()).unwrap();
    let listener = endpoint.listen(true).unwrap();
    let channel = endpoint.connect().unwrap();
    assert!(listener.ready().unwrap());
    let peer = listener.accept(&endpoint).unwrap();
    (guard, endpoint, channel, peer)
}

#[test]
fn nested_preflight_and_failed_edit_round_trip_on_one_connection() {
    let (_guard, endpoint, channel, peer) = connection_pair();
    let mut config = Config::default();
    config.basic.auto_commit_unique = false;
    let runtime = crate::RuntimeSnapshot {
        dict: core_engine::Dictionary::from_text("a\t甲\na\t乙\n").unwrap(),
        config,
        revision: 1,
        expressions: Default::default(),
        temporary: Default::default(),
        config_path: Default::default(),
        system_table_path: Default::default(),
        user_table_path: Default::default(),
    };
    let server =
        thread::spawn(move || server::Peer::serve(peer, Arc::new(ArcSwap::from_pointee(runtime))));
    let timeout = Duration::from_secs(3);
    assert!(matches!(
        receive(&channel, timeout).unwrap(),
        Response::Done {
            config: Some(_),
            ..
        }
    ));
    send(
        &channel,
        &Request::Command(Command::Key(1, InputEvent::Char('a'), None)),
        timeout,
    )
    .unwrap();
    assert!(
        matches!(receive(&channel, timeout).unwrap(), Response::Edit(EditSessionOp::CompositionUpdate { spelling, .. }, _) if spelling == "a")
    );
    send(
        &channel,
        &Request::Command(Command::WouldHandle(InputEvent::Space)),
        timeout,
    )
    .unwrap();
    assert!(matches!(
        receive(&channel, timeout).unwrap(),
        Response::Done { handled: true, .. }
    ));
    // A host reporting an uncertain partial write must be cleaned up before the next key.
    send(&channel, &Request::Edited(Err(false)), timeout).unwrap();
    assert!(matches!(
        receive(&channel, timeout).unwrap(),
        Response::Done {
            state: State {
                needs_cleanup: true,
                ..
            },
            ..
        }
    ));
    send(&channel, &Request::Command(Command::Recover), timeout).unwrap();
    assert!(matches!(
        receive(&channel, timeout).unwrap(),
        Response::Edit(EditSessionOp::EndComposition { .. }, _)
    ));
    send(&channel, &Request::Edited(Ok(None)), timeout).unwrap();
    assert!(matches!(
        receive(&channel, timeout).unwrap(),
        Response::Done {
            state: State {
                needs_cleanup: false,
                ..
            },
            ..
        }
    ));
    drop(channel);
    assert!(server.join().unwrap().is_err());
    client::check_connection_failure(&endpoint, false);
    client::check_connection_failure(&endpoint, true);
}

#[test]
fn width_switch_round_trips_without_an_edit_or_replacing_the_candidate_view() {
    let (_guard, _, channel, peer) = connection_pair();
    let snapshot = crate::RuntimeSnapshot {
        dict: core_engine::Dictionary::from_text("a\t甲\n").unwrap(),
        config: Config::default(),
        revision: 1,
        expressions: Default::default(),
        temporary: Default::default(),
        config_path: Default::default(),
        system_table_path: Default::default(),
        user_table_path: Default::default(),
    };
    let server =
        thread::spawn(move || server::Peer::serve(peer, Arc::new(ArcSwap::from_pointee(snapshot))));
    let timeout = Duration::from_secs(3);
    assert!(matches!(
        receive(&channel, timeout).unwrap(),
        Response::Done {
            state: State {
                full_width: false,
                ..
            },
            ..
        }
    ));
    for full in [true, false] {
        send(&channel, &Request::Command(Command::ToggleWidth), timeout).unwrap();
        assert!(
            matches!(receive(&channel, timeout).unwrap(), Response::Done {
            handled: true, state, candidates: None, .. } if state.full_width == full && state.chinese)
        );
        send(
            &channel,
            &Request::Command(Command::WouldHandle(InputEvent::Space)),
            timeout,
        )
        .unwrap();
        assert!(
            matches!(receive(&channel, timeout).unwrap(), Response::Done { handled, .. } if handled == full)
        );
    }
    drop(channel);
    assert!(server.join().unwrap().is_err());
}

#[test]
fn restricted_session_uses_shared_candidates_without_exposing_desktop_data() {
    let (_guard, _, channel, peer) = connection_pair();
    let mut config = Config::default();
    config.personal.predict = true;
    config.frequency.record = true;
    config.frequency.rank = true;
    config.dictionary.system_table = "private-location.dict".into();
    config.basic.auto_commit_unique = false;
    let runtime = crate::RuntimeSnapshot {
        dict: core_engine::Dictionary::from_text("ab\t甲\nab\t乙\n").unwrap(),
        config,
        revision: 1,
        expressions: Default::default(),
        temporary: Default::default(),
        config_path: Default::default(),
        system_table_path: Default::default(),
        user_table_path: Default::default(),
    };
    let server = thread::spawn(move || {
        server::Peer::serve_managed(
            peer,
            Arc::new(ArcSwap::from_pointee(runtime)),
            &parking_lot::Mutex::new(0),
            model_ipc::session_pipe::Access::AppContainer,
        )
    });
    let timeout = Duration::from_secs(3);
    let Response::Done {
        config: Some(config),
        ..
    } = receive(&channel, timeout).unwrap()
    else {
        panic!()
    };
    assert!(!config.personal.predict && !config.frequency.record);
    assert!(config.frequency.rank);
    assert_ne!(
        config.dictionary.system_table,
        std::path::Path::new("private-location.dict")
    );
    send(
        &channel,
        &Request::Command(Command::WordAvailable("ab".into(), "甲".into())),
        timeout,
    )
    .unwrap();
    assert!(matches!(
        receive(&channel, timeout).unwrap(),
        Response::Done { handled: false, .. }
    ));
    for key in ['a', 'b'] {
        send(
            &channel,
            &Request::Command(Command::Key(1, InputEvent::Char(key), None)),
            timeout,
        )
        .unwrap();
        assert!(matches!(
            receive(&channel, timeout).unwrap(),
            Response::Edit(..)
        ));
        send(&channel, &Request::Edited(Ok(None)), timeout).unwrap();
        let Response::Done {
            candidates: Some(view),
            ..
        } = receive(&channel, timeout).unwrap()
        else {
            panic!()
        };
        if key == 'b' {
            assert_eq!(view.items[0].text, "甲");
            for cmd in [
                Command::Rank(view.selection_token.unwrap(), view.selection_ids[0]),
                Command::Palette(0x75, true),
            ] {
                send(&channel, &Request::Command(cmd), timeout).unwrap();
                assert!(matches!(
                    receive(&channel, timeout).unwrap(),
                    Response::Done { handled: false, .. }
                ));
            }
        }
    }
    drop(channel);
    assert!(server.join().unwrap().is_err());
}
