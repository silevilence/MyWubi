//! 让搜索等 AppContainer 宿主只读访问输入法正在使用的数据。
//!
//! 不给容器写权限，不向兄弟文件继承；原子替换文件后须重新调用。
use std::path::Path;
use tip_manager::app_container::prepare_data_file;

pub(crate) fn prepare(config_path: &Path, config: &core_engine::Config) -> Result<(), String> {
    // A missing or inaccessible optional skin must not block ordinary input.
    prepare_data_file(config_path)?;
    let system = core_engine::config_path::resolve_resource_path(
        config_path,
        &config.dictionary.system_table,
    );
    prepare_data_file(&system)?;
    if config.dictionary.enable_user_dict {
        let user = core_engine::config_path::resolve_resource_path(
            config_path,
            &config.dictionary.user_table,
        );
        prepare_data_file(&user)?;
    }
    if let Some(path) =
        core_engine::skin::runtime::selection_path(config_path, &config.skins.windows)
    {
        prepare_data_file(&path)?;
    }
    for kind in core_engine::expressions::ExpressionKind::ALL {
        let selection = config.expressions.selection(kind);
        if selection.needed() {
            let path = selection.path(config_path, kind);
            prepare_data_file(&path)?;
        }
    }
    Ok(())
}
