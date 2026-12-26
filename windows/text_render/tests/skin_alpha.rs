use text_render::{Draw, TextSystem};

#[test]
fn transparent_round_frame_has_premultiplied_edges_and_no_opaque_background_leak() {
    let system = TextSystem::new().unwrap();
    let content = system.render_alpha(100, 60, 0x80ffffff, &[]).unwrap();
    let center = &content.pixels()[(30 * 100 + 50) * 4..][..4];
    assert!((127..=129).contains(&center[3]));
    let frame = content.framed(12.0, 1.0, 0xff245d51, 4.0).unwrap();
    assert_eq!((frame.width, frame.height), (116, 76));
    assert_eq!(&frame.pixels()[..4], &[0, 0, 0, 0]);
    assert!(!frame.body.contains(8, 8)); // cut-out corner
    assert!(frame.pixels()[(38 * 116 + 7) * 4 + 3] > 0);
    assert!(!frame.body.contains(7, 38)); // visible shadow
    assert!(frame.body.contains(8, 38)); // left border
    assert!(frame.body.contains(58, 38));
    for pixel in frame.pixels().as_chunks::<4>().0.iter() {
        assert!(pixel[..3].iter().all(|c| *c <= pixel[3]));
    }
    assert!((127..=129).contains(&frame.pixels()[((38 * 116 + 58) * 4) + 3]));
}

#[test]
fn window_shadow_preserves_the_frame_without_blocking_exterior_pixels() {
    let system = TextSystem::new().unwrap();
    let content = system.render_alpha(100, 60, 0x80ffffff, &[]).unwrap();
    let combined = content.framed(12.0, 1.0, 0xff245d51, 4.0).unwrap();
    let (window, shadow) = content.window_layers(12.0, 1.0, 0xff245d51, 4.0).unwrap();
    let shadow = shadow.unwrap();
    let width = window.width as usize;
    for (i, original) in combined.pixels().as_chunks::<4>().0.iter().enumerate() {
        let face = window.pixels().as_chunks::<4>().0[i];
        let decoration = shadow.pixels().as_chunks::<4>().0[i];
        if window.body.contains((i % width) as i32, (i / width) as i32) {
            assert_eq!(&face, original);
            assert_eq!(decoration, [0; 4]);
        } else {
            assert_eq!(face, [0; 4]);
            assert_eq!(&decoration, original);
        }
    }
    let clear = system.render_alpha(40, 20, 0, &[]).unwrap();
    let (window, shadow) = clear.window_layers(5.0, 0.0, 0, 0.0).unwrap();
    assert!(shadow.is_none());
    let width = window.width as usize;
    for (i, pixel) in window.pixels().as_chunks::<4>().0.iter().enumerate() {
        let inside = window.body.contains((i % width) as i32, (i / width) as i32);
        assert_eq!(pixel[3], u8::from(inside));
    }
}

#[test]
fn opaque_legacy_render_and_colored_text_remain_opaque() {
    let mut system = TextSystem::new().unwrap();
    let text = system.layout("你好 👩🏽‍💻 é", "Segoe UI", 20.0, 300.0).unwrap();
    let bitmap = system
        .render(
            320,
            80,
            0x00123456,
            &[Draw::Text {
                layout: &text,
                x: 8.0,
                y: 8.0,
                color: 0xffffffff,
            }],
        )
        .unwrap();
    assert!(bitmap
        .pixels()
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| p[3] == 255));
}
