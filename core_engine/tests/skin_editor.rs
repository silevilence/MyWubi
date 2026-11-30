use core_engine::skin::{editor::Draft, Package};

#[test]
fn editing_one_platform_preserves_other_platform_and_unknown_component_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let mut draft = Draft::builtin("jade").unwrap();
    let android = draft.package.files["android/appearance.toml"].clone();
    draft.package.files.insert(
        "windows/appearance.toml".into(),
        b"default_variant='light'\n[variants.light]\ntext='#112233'\n".to_vec(),
    );
    draft.export_new(&dir.path().join("edited.zip")).unwrap();
    let loaded = Package::open(&dir.path().join("edited.zip")).unwrap();
    assert_eq!(loaded.files["android/appearance.toml"], android);
    assert!(loaded.metadata.id.ends_with(".copy"));
}

#[test]
fn android_only_authoring_can_be_exported_without_a_device() {
    let dir = tempfile::tempdir().unwrap();
    let mut draft = Draft::builtin("jade").unwrap();
    draft.remove_platform("windows").unwrap();
    let path = "android/appearance.toml";
    let mut appearance: core_engine::skin::parameters::Appearance =
        toml::from_str(std::str::from_utf8(&draft.package.files[path]).unwrap()).unwrap();
    appearance
        .variants
        .get_mut("dark")
        .unwrap()
        .insert("pressed_background".into(), "#123456".into());
    draft.package.files.insert(
        path.into(),
        toml::to_string(&appearance).unwrap().into_bytes(),
    );
    let output = dir.path().join("android.zip");
    draft.export_new(&output).unwrap();
    let loaded = Package::open(&output).unwrap();
    let supported = [
        "container.zip/1".into(),
        "android.base/1".into(),
        "appearance.parameters/1".into(),
    ]
    .into();
    let effective = core_engine::skin::parameters::resolve(
        &loaded,
        "android",
        "jade",
        true,
        &Default::default(),
        false,
        &supported,
    )
    .unwrap();
    assert_eq!(effective.parameters.color("pressed_background"), 0xff123456);
    assert!(!loaded.platforms.contains_key("windows"));
}

#[test]
fn external_modification_blocks_export_and_failed_save_keeps_draft() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.zip");
    Draft::builtin("plain")
        .unwrap()
        .export_new(&source)
        .unwrap();
    let mut draft = Draft::open(&source).unwrap();
    draft.package.metadata.name = "changed".into();
    draft.dirty = true;
    std::fs::write(&source, b"external replacement").unwrap();
    assert!(draft.export_new(&dir.path().join("output.zip")).is_err());
    assert!(draft.dirty);
    assert_eq!(draft.package.metadata.name, "changed");
    assert!(!dir.path().join("output.zip").exists());
}

#[test]
fn platform_removal_and_private_resource_copy_preserve_shared_and_other_data() {
    let mut draft = Draft::builtin("jade").unwrap();
    draft
        .package
        .metadata
        .resources
        .insert("paper".into(), "shared/assets/paper.png".into());
    draft
        .package
        .files
        .insert("shared/assets/paper.png".into(), vec![1, 2, 3]);
    assert_eq!(
        draft.copy_shared_resource("paper", "android").unwrap(),
        "platform:paper"
    );
    draft.remove_platform("windows").unwrap();
    assert!(draft.package.files.contains_key("shared/assets/paper.png"));
    assert_eq!(
        draft.package.files["android/assets/paper.png"],
        vec![1, 2, 3]
    );
    assert!(draft.remove_platform("android").is_err());
    draft.add_platform("windows").unwrap();
    assert!(draft.package.platforms.contains_key("windows"));
    assert!(draft.package.encoded().is_ok());
}

#[test]
fn image_resource_edits_preserve_other_platform_and_block_referenced_deletion() {
    let mut draft = Draft::builtin("jade").unwrap();
    let bytes = include_bytes!("fixtures/skin-panel.png").to_vec();
    draft.import_png(None, "panel", bytes.clone()).unwrap();
    let windows = draft.package.files["windows/appearance.toml"].clone();
    let mut source =
        String::from_utf8(draft.package.files["android/appearance.toml"].clone()).unwrap();
    source.push_str("\n[images.light.background]\nresource='shared:panel'\nmode='nine_slice'\nslice=[4,4,4,4]\ncontent=[2,2,2,2]\nopacity=0.5\n");
    draft
        .package
        .files
        .insert("android/appearance.toml".into(), source.as_bytes().to_vec());
    draft
        .package
        .platforms
        .get_mut("android")
        .unwrap()
        .components[0]
        .capabilities
        .required
        .push("appearance.images/1".into());
    assert!(draft.remove_resource(None, "panel").is_err());
    draft.copy_shared_resource("panel", "android").unwrap();
    draft.package.files.insert(
        "android/appearance.toml".into(),
        source
            .replace("shared:panel", "platform:panel")
            .into_bytes(),
    );
    draft.remove_resource(None, "panel").unwrap();
    assert!(draft.remove_resource(Some("android"), "panel").is_err());
    assert_eq!(draft.package.files["windows/appearance.toml"], windows);
    assert_eq!(draft.package.files["android/assets/panel.png"], bytes);
    draft.validate_images().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("images.mywubi-skin");
    draft.export_new(&path).unwrap();
    let reopened = Draft::open(&path).unwrap();
    reopened.validate_images().unwrap();
    assert_eq!(reopened.package.files["windows/appearance.toml"], windows);
}

#[test]
fn minimum_app_versions_distinguish_strict_numeric_bounds_and_optional_legacy_metadata() {
    use core_engine::skin::compatibility::{catalog, Minimum};
    use semver::Version;
    for (expr, equal) in [(">0.9.10", false), (">=0.9.10", true)] {
        let min = Minimum::try_from(expr.to_owned()).unwrap();
        assert_eq!(min.accepts(&Version::new(0, 9, 10)), equal);
        assert!(min.accepts(&Version::new(0, 10, 0)));
        assert!(!min.accepts(&Version::new(0, 9, 9)));
    }
    for bad in ["", "0.15.5", "<0.12.0", ">0.x", ">=1"] {
        assert!(Minimum::try_from(bad.to_owned()).is_err());
    }
    assert!(catalog(Some("0.9.0")).unwrap().is_empty());
    assert!(!catalog(Some("0.10.0"))
        .unwrap()
        .iter()
        .any(|f| f.id == "android.images.space"));
    assert!(catalog(Some("0.12.0"))
        .unwrap()
        .iter()
        .any(|f| f.id == "android.images.space"));
    let dir = tempfile::tempdir().unwrap();
    let draft = Draft::builtin("jade").unwrap();
    assert!(draft.package.metadata.minimum_app_version.is_empty());
    let stamped = draft.package_for_save().unwrap();
    assert_eq!(
        stamped.metadata.minimum_app_version["windows"].to_string(),
        ">=0.10.0"
    );
    for (first, second) in [(&draft.package, &stamped), (&stamped, &draft.package)] {
        let store = dir
            .path()
            .join(if first.metadata.minimum_app_version.is_empty() {
                "legacy"
            } else {
                "new"
            });
        core_engine::skin::archive::install_package(&store, first).unwrap();
        assert!(
            core_engine::skin::archive::install_package(&store, second)
                .unwrap()
                .already_present
        );
    }
}

#[test]
fn content_insets_use_the_release_threshold_and_unknown_requirements_keep_their_floor() {
    use core_engine::skin::compatibility::analyze;
    let mut d = Draft::builtin("jade").unwrap();
    let path = "windows/appearance.toml";
    let original = d.package.files[path].clone();
    for (width, expected) in [(64, ">=0.10.0"), (65, ">=0.12.0")] {
        let mut bytes = original.clone();
        bytes.extend_from_slice(
            format!("\n[images.dark.background]\ncontent=[0,0,{width},0]\n").as_bytes(),
        );
        d.package.files.insert(path.into(), bytes);
        let report = analyze(&d.package).unwrap();
        assert_eq!(report.platforms["windows"].minimum.to_string(), expected);
        assert_eq!(report.platforms["android"].minimum.to_string(), ">=0.10.0");
    }
    d.package
        .platforms
        .get_mut("windows")
        .unwrap()
        .capabilities
        .required
        .push("future.paint/1".into());
    d.package
        .metadata
        .minimum_app_version
        .insert("windows".into(), ">1.2.3".to_owned().try_into().unwrap());
    let report = analyze(&d.package).unwrap();
    assert_eq!(report.minimum.to_string(), ">1.2.3");
    assert!(report.platforms["windows"]
        .unknown_required
        .contains("future.paint/1"));
    d.remove_platform("windows").unwrap();
    assert!(!d
        .package_for_save()
        .unwrap()
        .metadata
        .minimum_app_version
        .contains_key("windows"));
}
