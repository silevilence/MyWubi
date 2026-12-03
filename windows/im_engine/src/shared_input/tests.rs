use super::*;
use arc_swap::ArcSwap;
use model_ipc::session_pipe::Endpoint;
use std::{sync::Arc, thread};

#[test]
fn nested_preflight_and_failed_edit_round_trip_on_one_connection() {
    let endpoint = Endpoint::new(&std::env::current_exe().unwrap()).unwrap();
    let listener = endpoint.listen(true).unwrap();
    let channel = endpoint.connect().unwrap();
    assert!(listener.ready().unwrap());
    let peer = listener.accept(&endpoint).unwrap();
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
