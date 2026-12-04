//! Shared native candidate presentation.
pub use text_render::candidate_data::*;

pub(crate) fn rank_confirmation_control(menu: RankMenu, vk: u16) -> Option<usize> {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    match VIRTUAL_KEY(vk) {
        VK_RETURN | VK_SPACE => Some(RANK_SLOT + (menu.rank - menu.page_start())),
        _ if (VK_1.0..=VK_9.0).contains(&vk) => Some(RANK_SLOT + usize::from(vk - VK_1.0)),
        _ => None,
    }
}
