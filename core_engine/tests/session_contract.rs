use core_engine::{runtime::RuntimeSnapshot, session::*, *};
use std::sync::Arc;

fn runtime(revision: u64) -> Arc<RuntimeSnapshot> {
    Arc::new(RuntimeSnapshot {
        revision,
        dict: Dictionary::from_text("---\ntemporary:\n  key: '`'\n---\na\t甲\naaaa\t王\nb\t工\n")
            .unwrap(),
        expressions: Arc::default(),
        temporary: Arc::new(TemporaryTables {
            pinyin: Some(Dictionary::from_text("---\ntype: pinyin\n---\nni\t你\n").unwrap()),
            ..Default::default()
        }),
        config: {
            let mut c = Config::default();
            c.basic.auto_commit_unique = false;
            c
        },
        config_path: "c".into(),
        system_table_path: "s".into(),
        user_table_path: "u".into(),
    })
}
fn session(profile: BehaviorProfile) -> Session {
    Session::new(
        &runtime(1),
        profile,
        HostContext {
            editor: 7,
            epoch: 1,
            ..Default::default()
        },
    )
}
fn apply(s: &mut Session, a: Action) -> PreparedEdit {
    let p = s.prepare(a).unwrap();
    assert!(s.is_current(p.token));
    assert_eq!(
        s.acknowledge(p.token, HostOutcome::Applied).status,
        AckStatus::Published
    );
    p
}
fn text(s: &mut Session, text: &str) {
    for c in text.chars() {
        apply(s, Action::InputText(c, TextIntent::Normal));
    }
}
fn legacy_text(s: &mut Session, text: &str) {
    for c in text.chars() {
        apply(s, Action::Legacy(InputEvent::Char(c)));
    }
}

fn punctuation_session(profile: BehaviorProfile) -> Session {
    let mut r = runtime(1);
    Arc::make_mut(&mut r).config = Config::from_str(
        r#"[basic]
auto_commit_unique = false
ascii_punctuation_after_digit = true
punctuation = [
    { key = "/", half = "——", full = "／" },
    { key = "\\", half = "abc", full = "＼" },
    { key = "^", half = "^", full = "↑" },
    { key = "'", half = "‘", full = "『" },
    { key = "'", second = true, half = "’", full = "』" },
    { key = '"', half = "“", full = "「" },
    { key = '"', second = true, half = "”", full = "」" },
]"#,
    )
    .unwrap();
    Session::new(&r, profile, HostContext::default())
}

fn key_symbol(c: char) -> Action {
    let event = serde_json::from_value(serde_json::json!({"Punctuation":c})).unwrap();
    Action::Legacy(event)
}

fn committed(s: &mut Session, action: Action, expected: &str) {
    assert!(s.would_handle(&action));
    let p = apply(s, action);
    assert!(
        matches!(&p.op, EditSessionOp::CommitAndReplace {text, ..} if text == expected),
        "{:?} != {expected}",
        p.op
    );
}

#[test]
fn physical_punctuation_preserves_original_keys_until_width_and_code_are_known() {
    let mut s = punctuation_session(BehaviorProfile::LegacyV1);
    committed(&mut s, key_symbol('/'), "——");
    committed(&mut s, key_symbol('\\'), "abc");
    committed(&mut s, key_symbol('.'), "。");
    assert!(!s.would_handle(&key_symbol('^')));
    legacy_text(&mut s, "a");
    committed(&mut s, key_symbol('^'), "甲^");
    s.toggle_width().unwrap();
    committed(&mut s, key_symbol('^'), "↑");
    committed(&mut s, key_symbol('/'), "／");
    committed(&mut s, key_symbol('\\'), "＼");
    committed(&mut s, key_symbol('-'), "－");
}

#[test]
fn punctuation_reload_preserves_width_and_respects_table_codes_and_entry_keys() {
    let mut r = runtime(2);
    let next = Arc::make_mut(&mut r);
    next.config = Config::from_str(
        r#"[basic]
auto_commit_unique = false
punctuation = [
    { key = "/", half = "《", full = "》" },
    { key = ".", half = "※", full = "！！" },
    { key = "!", half = "？", full = "？？" },
]"#,
    )
    .unwrap();
    next.dict =
        Dictionary::from_text("---\ncharset: 'abc/'\ntemporary:\n  key: '!'\n---\n/\t码\na\t字\n")
            .unwrap();
    let mut s = session(BehaviorProfile::LegacyV1);
    s.toggle_width().unwrap();
    if let Some(edit) = s.apply_runtime(r.clone()).unwrap() {
        s.acknowledge(edit.token, HostOutcome::Applied);
    }
    committed(&mut s, key_symbol('.'), "！！");
    apply(&mut s, key_symbol('/'));
    assert_eq!(s.state_machine().spelling(), "/");
    committed(&mut s, InputEvent::Space.into(), "码");
    apply(&mut s, key_symbol('!'));
    assert_eq!(s.state_machine().mode(), InputMode::Menu);
    apply(&mut s, InputEvent::Esc.into());
    legacy_text(&mut s, "a");
    committed(&mut s, key_symbol('!'), "字？？");
    let mut s = Session::new(&r, BehaviorProfile::TouchV1, HostContext::default());
    text(&mut s, "/");
    committed(&mut s, Action::Space, "码");
}

#[test]
fn mapped_suffix_backspace_cancel_and_numeric_exceptions_preserve_the_original_intent() {
    let mut s = punctuation_session(BehaviorProfile::LegacyV1);
    legacy_text(&mut s, "z");
    apply(&mut s, key_symbol('\\'));
    assert_eq!(s.state_machine().spelling(), "zabc");
    apply(&mut s, key_symbol('\''));
    apply(&mut s, InputEvent::Backspace.into());
    apply(&mut s, key_symbol('\''));
    assert_eq!(s.state_machine().spelling(), "zabc‘");
    apply(&mut s, InputEvent::Esc.into());
    committed(&mut s, key_symbol('\''), "‘");
    let mut s = punctuation_session(BehaviorProfile::TouchV1);
    for (c, expected) in [
        ('3', "3"),
        ('.', "."),
        ('1', "1"),
        ('4', "4"),
        ('/', "/"),
        ('/', "——"),
        ('.', "。"),
    ] {
        committed(&mut s, Action::InputText(c, TextIntent::Normal), expected);
    }
    committed(&mut s, Action::InputSymbol('/'), "/");
    committed(&mut s, Action::InsertLiteral("http://a".into()), "http://a");
}

#[test]
fn a_rejected_quote_retries_the_same_side_and_both_kinds_alternate_independently() {
    for profile in [BehaviorProfile::LegacyV1, BehaviorProfile::TouchV1] {
        let mut s = punctuation_session(profile);
        let key = |c| {
            if profile == BehaviorProfile::LegacyV1 {
                key_symbol(c)
            } else {
                Action::InputText(c, TextIntent::Normal)
            }
        };
        for _ in 0..2 {
            assert!(s.would_handle(&key('"')));
        }
        let p = s.prepare(key('"')).unwrap();
        assert!(matches!(p.op,EditSessionOp::CommitAndReplace {text,..} if text=="“"));
        assert_eq!(
            s.acknowledge(p.token, HostOutcome::RejectedBeforeWrite)
                .status,
            AckStatus::Retained
        );
        committed(&mut s, key('"'), "“");
        committed(&mut s, key('\''), "‘");
        s.toggle_width().unwrap();
        committed(&mut s, key('"'), "」");
        committed(&mut s, key('\''), "』");
        committed(&mut s, key('"'), "「");
        s.invalidate_context(
            HostContext {
                editor: 99,
                ..Default::default()
            },
            true,
        );
        committed(&mut s, key('"'), "「");
    }
}

#[test]
fn touch_english_converts_direct_letters_without_rewriting_lookup_results() {
    let mut r = runtime(1);
    Arc::make_mut(&mut r).temporary = Arc::new(TemporaryTables {
        english: Some(Dictionary::from_text("hi\tHello\n").unwrap()),
        ..Default::default()
    });
    let mut s = Session::new(&r, BehaviorProfile::TouchV1, HostContext::default());
    apply(&mut s, Action::SetBaseMode(BaseMode::English));
    s.toggle_width().unwrap();
    for (input, key, expected) in [
        ("hi", Action::Space, "Hello　"),
        ("Ab", Action::Enter, "Ａｂ"),
        ("xy", Action::Space, "ｘｙ　"),
        ("Cd", Action::InputText('3', TextIntent::Normal), "Ｃｄ３"),
    ] {
        text(&mut s, input);
        assert_eq!(s.state_machine().spelling(), input);
        assert!(
            matches!(apply(&mut s, key).op,
            EditSessionOp::CommitAndReplace {text, ..} if text == expected),
            "{input}"
        );
    }
}

#[test]
fn width_switch_keeps_candidate_identity_and_never_converts_private_or_pasted_text() {
    use config::CharacterWidth;
    let mut s = session(BehaviorProfile::TouchV1);
    assert_eq!(s.character_width(), CharacterWidth::Half);
    text(&mut s, "a");
    let before = s.candidate_window(0, 5);
    assert_eq!(s.toggle_width().unwrap(), CharacterWidth::Full);
    assert_eq!(s.candidate_window(0, 5), before);
    assert!(
        matches!(apply(&mut s, Action::Space).op, EditSessionOp::CommitAndReplace {text, ..} if text == "甲")
    );
    for (action, expected) in [
        (Action::InputText('3', TextIntent::Normal), "３"),
        (Action::Space, "　"),
        (Action::InsertLiteral("A B1".into()), "A B1"),
        (Action::InputText('A', TextIntent::Literal), "A"),
    ] {
        assert!(
            matches!(apply(&mut s, action).op, EditSessionOp::CommitAndReplace {text, ..} if text == expected),
            "{expected}"
        );
    }
    s.invalidate_context(
        HostContext {
            purpose: InputPurpose::Password,
            ..Default::default()
        },
        false,
    );
    assert!(
        matches!(apply(&mut s, Action::InputText('3', TextIntent::Normal)).op, EditSessionOp::CommitAndReplace {text, ..} if text == "3")
    );
    assert_eq!(s.toggle_width().unwrap(), CharacterWidth::Half);
}

#[test]
fn full_width_affects_only_direct_text_and_not_codes_selections_or_temporary_english() {
    let mut r = runtime(1);
    let snapshot = Arc::make_mut(&mut r);
    snapshot.config = Config::from_str("[basic]\ncharacter_width = 'full'").unwrap();
    snapshot.dict =
        Dictionary::from_text("---\ntemporary:\n  key: '`'\n---\na\tA1\nb\tB2\n").unwrap();
    let mut s = Session::new(&r, BehaviorProfile::LegacyV1, HostContext::default());
    for (event, expected) in [(InputEvent::Char('3'), "３"), (InputEvent::Space, "　")] {
        assert!(s.would_handle_legacy(&event, false));
        assert!(matches!(apply(&mut s, event.into()).op,
            EditSessionOp::CommitAndReplace {text, ..} if text == expected));
    }
    for key in [InputEvent::Char('1'), InputEvent::Space] {
        legacy_text(&mut s, "a");
        assert_eq!(s.state_machine().spelling(), "a");
        assert!(matches!(apply(&mut s, key.into()).op,
            EditSessionOp::CommitAndReplace {text, ..} if text == "A1"));
    }
    legacy_text(&mut s, "`2MyWubi");
    assert!(matches!(apply(&mut s, InputEvent::Enter.into()).op,
        EditSessionOp::CommitAndReplace {text, ..} if text == "MyWubi"));
    let close = s.set_input_gate(false).unwrap().unwrap();
    s.acknowledge(close.token, HostOutcome::Applied);
    for (event, expected) in [
        (InputEvent::Char('A'), "Ａ"),
        (InputEvent::Char('z'), "ｚ"),
        (InputEvent::Char('0'), "０"),
        (InputEvent::Space, "　"),
    ] {
        assert!(!s.would_handle_legacy(&event, true));
        assert!(s.would_handle_legacy(&event, false));
        assert!(matches!(apply(&mut s, event.into()).op,
            EditSessionOp::CommitAndReplace {text, ..} if text == expected));
    }
    assert!(!s.would_handle_legacy(&InputEvent::Enter, false));
}

#[test]
fn shifted_initial_enters_temporary_english_unless_disabled() {
    // Windows sends the translated Shift key through the shared engine protocol.
    let shift_m: InputEvent = serde_json::from_str(r#"{"ShiftLetter":"M"}"#).unwrap();
    for (option, shifted, expected) in [
        ("shift", true, InputMode::English),
        ("shift", false, InputMode::Main),
        ("all", false, InputMode::English),
        ("off", true, InputMode::Main),
    ] {
        let mut r = runtime(1);
        let snapshot = Arc::make_mut(&mut r);
        snapshot.dict = Dictionary::from_text("---\ncharset: Ma\n---\nM\t大写\na\t甲\n").unwrap();
        snapshot.config =
            Config::from_str(&format!("[basic]\nuppercase_english = '{option}'")).unwrap();
        let mut s = Session::new(&r, BehaviorProfile::LegacyV1, HostContext::default());
        let event = if shifted {
            shift_m.clone()
        } else {
            InputEvent::Char('M')
        };
        assert!(!s.would_handle_legacy(&event, true));
        assert!(s.would_handle_legacy(&event, false));
        apply(&mut s, event.into());
        assert_eq!(s.state_machine().mode(), expected);
        assert_eq!(s.state_machine().spelling(), "M");
        if expected == InputMode::Main {
            assert_eq!(s.state_machine().candidates(), ["大写"]);
        }
        apply(&mut s, InputEvent::Esc.into());
        legacy_text(&mut s, "a");
        apply(&mut s, shift_m.clone().into());
        assert_eq!(s.state_machine().mode(), InputMode::Main);
        assert_eq!(s.state_machine().spelling(), "aM");
    }
}

#[test]
fn all_uppercase_setting_starts_english_only_at_the_start_of_a_round() {
    let mut r = runtime(1);
    Arc::make_mut(&mut r).config = Config::from_str("[basic]\nuppercase_english = 'all'").unwrap();
    let mut s = Session::new(&r, BehaviorProfile::LegacyV1, HostContext::default());
    legacy_text(&mut s, "MyWubi");
    assert_eq!(s.temporary_mode(), Some(TemporaryMode::English));
    assert_eq!(s.state_machine().spelling(), "MyWubi");
    assert!(matches!(
        apply(&mut s, Action::Legacy(InputEvent::Enter)).op,
        EditSessionOp::CommitAndReplace {text, ..} if text == "MyWubi"
    ));
    legacy_text(&mut s, "aB");
    assert_eq!(s.state_machine().mode(), InputMode::Main);
    assert_eq!(s.state_machine().spelling(), "aB");
}

#[test]
fn touch_preview_is_not_published_busy_does_not_consume_next_key_and_ack_is_unique() {
    let mut s = session(BehaviorProfile::TouchV1);
    let p = s.prepare(Action::InputCode('a')).unwrap();
    assert_eq!(s.status(), SessionStatus::AwaitingAck);
    assert_eq!(s.state_machine().spelling(), "");
    assert!(!s.snapshot().visible);
    assert_eq!(s.candidate_window(0, 10).total, 0);
    assert_eq!(s.prepare(Action::Space), Err(SessionError::Busy));
    assert_eq!(
        s.acknowledge(p.token, HostOutcome::Applied).status,
        AckStatus::Published
    );
    assert_eq!(s.candidate_window(0, 10).total, 2);
    assert_eq!(
        s.acknowledge(p.token, HostOutcome::Applied).status,
        AckStatus::Stale
    );
    assert_eq!(
        apply(&mut s, Action::Space).op,
        EditSessionOp::CommitAndReplace {
            text: "甲".into(),
            replace_len: 0
        }
    );
}

#[test]
fn active_mode_switch_waits_for_success_and_rejection_preserves_old_input() {
    let mut s = session(BehaviorProfile::TouchV1);
    text(&mut s, "a");
    let switch = s.prepare(Action::SetBaseMode(BaseMode::English)).unwrap();
    assert_eq!(s.base_mode(), BaseMode::Main);
    assert_eq!(s.state_machine().spelling(), "a");
    assert_eq!(
        s.acknowledge(switch.token, HostOutcome::RejectedBeforeWrite)
            .status,
        AckStatus::Retained
    );
    assert_eq!(s.state_machine().spelling(), "a");
    apply(&mut s, Action::SetBaseMode(BaseMode::English));
    assert_eq!(s.base_mode(), BaseMode::English);
    apply(&mut s, Action::BeginTemporary(TemporaryMode::Pinyin));
    text(&mut s, "ni");
    apply(&mut s, Action::Space);
    assert_eq!(s.base_mode(), BaseMode::English);
}

#[test]
fn legacy_nested_input_advances_processing_before_ack_and_outer_cannot_publish() {
    let mut s = session(BehaviorProfile::LegacyV1);
    let outer = s.prepare(Action::Legacy(InputEvent::Char('a'))).unwrap();
    assert_eq!(s.state_machine().spelling(), "a");
    assert!(!s.snapshot().visible);
    let inner = s.prepare(Action::Legacy(InputEvent::Char('a'))).unwrap();
    assert!(!s.is_current(outer.token));
    s.acknowledge(inner.token, HostOutcome::Applied);
    assert_eq!(
        s.acknowledge(outer.token, HostOutcome::OutcomeUnknown)
            .status,
        AckStatus::Stale
    );
    assert_eq!(s.snapshot().spelling, "aa");
    assert_eq!(s.status(), SessionStatus::Ready);
}

#[test]
fn legacy_only_temporary_handle_rolls_back_not_switch_or_runtime_adoption() {
    let mut s = session(BehaviorProfile::LegacyV1);
    legacy_text(&mut s, "`1ni");
    let p = s.prepare(Action::Legacy(InputEvent::Space)).unwrap();
    assert_eq!(s.state_machine().mode(), InputMode::Main);
    assert_eq!(
        s.acknowledge(p.token, HostOutcome::RejectedBeforeWrite)
            .status,
        AckStatus::Retained
    );
    assert_eq!(s.state_machine().spelling(), "ni");
    let p = s.set_input_gate(false).unwrap().unwrap();
    assert!(!s.input_gate());
    assert_eq!(
        s.acknowledge(p.token, HostOutcome::RejectedBeforeWrite)
            .status,
        AckStatus::NeedsCleanup
    );
    assert_eq!(s.state_machine().mode(), InputMode::Main);
    let p = s.apply_runtime(runtime(2)).unwrap().unwrap();
    assert_eq!(s.revision(), 2);
    s.acknowledge(p.token, HostOutcome::RejectedBeforeWrite);
    assert_eq!(s.revision(), 2);
}

#[test]
fn partial_and_unknown_results_never_replay_commits_and_recovery_preserves_intent() {
    for outcome in [
        HostOutcome::PartiallyApplied { completed_steps: 1 },
        HostOutcome::OutcomeUnknown,
    ] {
        let mut s = session(BehaviorProfile::TouchV1);
        text(&mut s, "a");
        let p = s.prepare(Action::Space).unwrap();
        s.acknowledge_with_ownership(p.token, outcome, true);
        assert_eq!(s.status(), SessionStatus::NeedsCleanup);
        let cleanup = s.recover().unwrap().unwrap();
        assert_eq!(
            cleanup.op,
            EditSessionOp::EndComposition { delete_text: false }
        );
        s.acknowledge_with_ownership(cleanup.token, HostOutcome::OutcomeUnknown, true);
        let retry = s.recover().unwrap().unwrap();
        assert_eq!(retry.op, cleanup.op);
        s.acknowledge(retry.token, HostOutcome::Applied);
        assert_eq!(s.status(), SessionStatus::Ready);
        assert_eq!(s.last_outcome(), Some(HostOutcome::Applied));
    }
    let mut s = session(BehaviorProfile::TouchV1);
    apply(&mut s, Action::BeginTemporary(TemporaryMode::Pinyin));
    text(&mut s, "ni");
    let cancel = s.lose_focus().unwrap();
    s.acknowledge_with_ownership(cancel.token, HostOutcome::OutcomeUnknown, true);
    assert_eq!(
        s.recover().unwrap().unwrap().op,
        EditSessionOp::EndComposition { delete_text: true }
    );
}

#[test]
fn context_change_and_close_interrupt_pending_and_do_not_delete_new_selection() {
    let mut s = session(BehaviorProfile::TouchV1);
    text(&mut s, "a");
    let old = s.prepare(Action::Space).unwrap();
    let new = HostContext {
        editor: 8,
        epoch: 2,
        ..Default::default()
    };
    s.invalidate_context(new, true);
    assert!(!s.is_current(old.token));
    assert!(s.recover().unwrap().is_none());
    assert_eq!(
        s.acknowledge(old.token, HostOutcome::Applied).status,
        AckStatus::Stale
    );
    let p = s.prepare(Action::InputCode('b')).unwrap();
    s.close();
    assert!(!s.is_current(p.token));
    assert_eq!(s.prepare(Action::Space), Err(SessionError::Closed));
    assert_eq!(
        s.acknowledge(p.token, HostOutcome::Applied).status,
        AckStatus::Stale
    );
}

#[test]
fn local_preedit_host_uses_current_selection_and_unknown_result_is_not_retried() {
    let mut s = Session::new(
        &runtime(1),
        BehaviorProfile::TouchV1,
        HostContext {
            supports_preedit: false,
            ..Default::default()
        },
    );
    let p = apply(&mut s, Action::InputCode('a'));
    assert_eq!(p.op, EditSessionOp::NoOp);
    assert!(s.snapshot().visible);
    let commit = s.prepare(Action::Space).unwrap();
    assert_eq!(commit.target, EditTarget::CurrentSelection);
    s.acknowledge(commit.token, HostOutcome::OutcomeUnknown);
    assert!(s.recover().unwrap().is_none());
    assert_eq!(s.candidate_window(0, 10).total, 0);
}

#[test]
fn local_base_preedit_is_committed_raw_before_focus_loss_or_runtime_update() {
    for update_runtime in [false, true] {
        let mut s = Session::new(
            &runtime(1),
            BehaviorProfile::TouchV1,
            HostContext {
                supports_preedit: false,
                ..Default::default()
            },
        );
        apply(&mut s, Action::InputCode('a'));
        let finish = if update_runtime {
            s.apply_runtime(runtime(2)).unwrap().unwrap()
        } else {
            s.lose_focus().unwrap()
        };
        assert_eq!(
            finish.op,
            EditSessionOp::CommitAndReplace {
                text: "a".into(),
                replace_len: 0
            }
        );
        assert_eq!(finish.target, EditTarget::CurrentSelection);
        s.acknowledge(finish.token, HostOutcome::Applied);
        assert_eq!(s.state_machine().spelling(), "");
        assert_eq!(s.candidate_window(0, 10).total, 0);
    }
}

#[test]
fn deferred_runtime_is_applied_after_ack_and_only_latest_is_adopted() {
    let mut s = session(BehaviorProfile::TouchV1);
    let p = s.prepare(Action::InputCode('a')).unwrap();
    assert!(s.apply_runtime(runtime(2)).unwrap().is_none());
    assert!(s.apply_runtime(runtime(3)).unwrap().is_none());
    assert_eq!(s.revision(), 1);
    let ack = s.acknowledge(p.token, HostOutcome::Applied);
    let cleanup = ack.follow_up.unwrap();
    assert_eq!(s.revision(), 3);
    assert!(s.is_current(cleanup.token));
    s.acknowledge(cleanup.token, HostOutcome::Applied);
    assert_eq!(s.candidate_window(0, 10).total, 0);
}

#[test]
fn password_input_is_literal_without_candidate_previews() {
    let mut s = Session::new(
        &runtime(1),
        BehaviorProfile::TouchV1,
        HostContext {
            purpose: InputPurpose::Password,
            ..Default::default()
        },
    );
    let p = apply(&mut s, Action::InputCode('a'));
    assert_eq!(
        p.op,
        EditSessionOp::CommitAndReplace {
            text: "a".into(),
            replace_len: 0
        }
    );
    assert!(!s.snapshot().visible);
    assert_eq!(s.candidate_window(0, 10).total, 0);
    assert!(matches!(
        s.prepare(Action::BeginTemporary(TemporaryMode::Pinyin)),
        Err(SessionError::Rejected(_))
    ));
    assert!(!s.would_handle(&Action::Enter));
    assert_eq!(
        apply(&mut s, Action::Enter).disposition,
        Disposition::NotHandled
    );
    let p = apply(&mut s, Action::Legacy(InputEvent::Char('a')));
    assert_eq!(
        p.op,
        EditSessionOp::CommitAndReplace {
            text: "a".into(),
            replace_len: 0
        }
    );
    assert_eq!(s.candidate_window(0, 10).total, 0);
}

#[test]
fn unknown_ownership_is_not_inferred_from_a_previous_successful_preedit() {
    let mut s = session(BehaviorProfile::TouchV1);
    text(&mut s, "a");
    assert!(s.context().owns_preedit);
    let p = s.prepare(Action::Space).unwrap();
    s.acknowledge(p.token, HostOutcome::OutcomeUnknown);
    assert!(!s.context().owns_preedit);
    assert!(s.recover().unwrap().is_none());
    assert_eq!(s.candidate_window(0, 10).total, 0);
}

#[test]
fn changed_context_adopts_latest_waiting_runtime_without_waiting_for_stale_ack() {
    let mut s = session(BehaviorProfile::TouchV1);
    let p = s.prepare(Action::InputCode('a')).unwrap();
    s.apply_runtime(runtime(3)).unwrap();
    s.apply_runtime(runtime(2)).unwrap();
    s.invalidate_context(
        HostContext {
            editor: 9,
            epoch: 2,
            ..Default::default()
        },
        true,
    );
    assert_eq!(s.revision(), 3);
    assert_eq!(s.status(), SessionStatus::Ready);
    assert_eq!(
        s.acknowledge(p.token, HostOutcome::Applied).status,
        AckStatus::Stale
    );
    assert!(s.apply_runtime(runtime(1)).unwrap().is_none());
}

#[test]
fn none_keeps_view_and_overflow_has_one_edit_operation_with_converted_attribute() {
    let mut s = session(BehaviorProfile::LegacyV1);
    legacy_text(&mut s, "aaaa");
    let before = s.snapshot().clone();
    let p = apply(&mut s, Action::Legacy(InputEvent::PagePrev));
    assert_eq!(p.preview, core_engine::candidates::ViewUpdate::Unchanged);
    assert_eq!(*s.snapshot(), before);
    let p = apply(&mut s, Action::Legacy(InputEvent::Char('b')));
    assert_eq!(
        p.op,
        EditSessionOp::CommitThenUpdate {
            text: "王".into(),
            replace_len: 4,
            spelling: "b".into(),
            attr: DisplayAttrKind::Converted
        }
    );
}

#[test]
fn repeat_key_exposes_one_page_of_confirmed_commits_in_both_profiles() {
    for profile in [BehaviorProfile::LegacyV1, BehaviorProfile::TouchV1] {
        let mut runtime = (*runtime(1)).clone();
        runtime.config.basic.candidate_count = 2;
        runtime.dict = Dictionary::from_text(
            "---\nrepeat_key: z\nwildcard_key: z\nmax_code_len: 2\n---\na\t甲\nb\t乙\nba\t丙\n",
        )
        .unwrap();
        let mut s = Session::new(&runtime, profile, HostContext::default());
        let key = |c| {
            if profile == BehaviorProfile::LegacyV1 {
                Action::Legacy(InputEvent::Char(c))
            } else {
                Action::InputText(c, TextIntent::Normal)
            }
        };
        apply(&mut s, key('z'));
        assert_eq!(s.candidate_window(0, 10).total, 0);
        apply(&mut s, Action::Cancel);
        for c in ['a', 'b', 'a', 'a'] {
            apply(&mut s, key(c));
            apply(&mut s, Action::Space);
        }
        let rejected = s.prepare(Action::InsertLiteral("拒写".into())).unwrap();
        s.acknowledge(rejected.token, HostOutcome::RejectedBeforeWrite);
        if let Some(cleanup) = s.recover().unwrap() {
            s.acknowledge(cleanup.token, HostOutcome::Applied);
        }
        apply(&mut s, key('z'));
        assert_eq!(s.state_machine().candidates(), ["甲", "乙"]);
        assert_eq!(s.candidate_window(1, 10).candidates[0].text, "乙");
        apply(&mut s, key('a'));
        assert_eq!(s.state_machine().candidates(), ["丙"]);
        apply(&mut s, Action::Backspace);
        assert_eq!(s.state_machine().candidates(), ["甲", "乙"]);
        let window = s.candidate_window(1, 1);
        let commit = apply(
            &mut s,
            Action::SelectCandidate(window.query_revision, window.candidates[0].id),
        );
        assert!(matches!(commit.op, EditSessionOp::CommitAndReplace { text, .. } if text == "乙"));
        apply(&mut s, key('a'));
        let punct = if profile == BehaviorProfile::LegacyV1 {
            Action::Legacy(InputEvent::Symbol('，'))
        } else {
            Action::InputSymbol('，')
        };
        let with_comma = apply(&mut s, punct);
        assert!(
            matches!(with_comma.op, EditSessionOp::CommitAndReplace { text, .. } if text == "甲，")
        );
        for punctuation in ["。", "……", "?!"] {
            apply(&mut s, Action::InsertLiteral(punctuation.into()));
        }
        apply(&mut s, key('z'));
        assert_eq!(s.state_machine().candidates(), ["甲", "乙"]);
        apply(&mut s, Action::Cancel);
        apply(&mut s, key('b'));
        apply(&mut s, key('a'));
        apply(&mut s, key('z'));
        assert_eq!(s.state_machine().candidates(), ["丙", "甲"]);
        assert_eq!(s.snapshot().items[0].text, "丙");
        s.set_assistance_allowed(false);
        assert_eq!(s.candidate_window(0, 10).total, 0);
        apply(&mut s, Action::Cancel);
        apply(&mut s, Action::InsertLiteral("私密".into()));
        s.set_assistance_allowed(true);
        apply(&mut s, key('z'));
        assert_eq!(s.candidate_window(0, 10).total, 0);
    }
}
