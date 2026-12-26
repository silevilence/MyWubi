//! 本输入法 TIP（Text Input Processor）跨进程复用的 COM 标识符。
//!
//! 常量定义已迁移至 `tip_manager::guids`，本文件仅做 re-export 以保持
//! im_engine 内部 `crate::guids` 引用不中断。

pub use tip_manager::guids::*;

/// 全半角按钮使用独立标识，不占用系统中英文按钮。
pub(crate) const GUID_LBI_WIDTH: windows::core::GUID =
    windows::core::GUID::from_u128(0x363fb5d5_f273_4b3d_ab15_9406f75b6846);

/// 中英文切换保留键。
pub(crate) const GUID_PRESERVED_SHIFT: windows::core::GUID =
    windows::core::GUID::from_u128(0x1a2b3c4d_5e6f_7a8b_9c0d_1e2f3a4b5c6d);

pub(crate) const GUID_WORD_W: windows::core::GUID =
    windows::core::GUID::from_u128(0x8aba5263_8499_4e11_be0b_ad576335de30);
pub(crate) const GUID_WORD_F12: windows::core::GUID =
    windows::core::GUID::from_u128(0xfc444e56_8dfb_4cd2_bf7a_2b8d3ffaea00);
