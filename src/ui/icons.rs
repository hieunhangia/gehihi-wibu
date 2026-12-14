use iced::widget::svg;

const MIC_ON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="2.5" width="6" height="11" rx="3"/><path d="M5 10.5a7 7 0 0 0 14 0"/><line x1="12" y1="17.5" x2="12" y2="21.5"/><line x1="8.5" y1="21.5" x2="15.5" y2="21.5"/></svg>"##;

const MIC_OFF_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><line x1="3" y1="3" x2="21" y2="21"/><path d="M9 9v1.5a3 3 0 0 0 5.12 2.12"/><path d="M15 9.34V5.5a3 3 0 0 0-5.94-.6"/><path d="M17 16.95A7 7 0 0 1 5 10.5"/><path d="M19 10.5a7 7 0 0 1-.11 1.23"/><line x1="12" y1="17.5" x2="12" y2="21.5"/><line x1="8.5" y1="21.5" x2="15.5" y2="21.5"/></svg>"##;

const PLAY_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000000"><path d="M7.5 5.25a1 1 0 0 1 1.52-.85l10.25 6.75a1 1 0 0 1 0 1.7L9.02 19.6A1 1 0 0 1 7.5 18.75V5.25z"/></svg>"##;

const STOP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000000"><rect x="6" y="6" width="12" height="12" rx="2.5"/></svg>"##;

const SCREEN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="12.5" rx="2"/><line x1="8" y1="20" x2="16" y2="20"/><line x1="12" y1="16.5" x2="12" y2="20"/></svg>"##;

const CLOSE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><line x1="6" y1="6" x2="18" y2="18"/><line x1="18" y1="6" x2="6" y2="18"/></svg>"##;

const MOVE_CORNER_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2.5"/><rect x="13" y="7" width="5" height="4" rx="1"/><path d="M10 15H7v-3"/><path d="M7 15l4-4"/></svg>"##;

pub fn mic_on_icon() -> svg::Handle {
    svg::Handle::from_memory(MIC_ON_SVG)
}

pub fn mic_off_icon() -> svg::Handle {
    svg::Handle::from_memory(MIC_OFF_SVG)
}

pub fn play_icon() -> svg::Handle {
    svg::Handle::from_memory(PLAY_SVG)
}

pub fn stop_icon() -> svg::Handle {
    svg::Handle::from_memory(STOP_SVG)
}

pub fn screen_icon() -> svg::Handle {
    svg::Handle::from_memory(SCREEN_SVG)
}

pub fn close_icon() -> svg::Handle {
    svg::Handle::from_memory(CLOSE_SVG)
}

pub fn move_corner_icon() -> svg::Handle {
    svg::Handle::from_memory(MOVE_CORNER_SVG)
}
