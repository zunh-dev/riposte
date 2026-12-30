//! Local artwork remains available in offline builds and tests.
use super::*;

const LOGO_SIDE: Pixels = px(29.);

pub fn render_logo(scale: f32, cx: &App) -> Option<Arc<RenderImage>> {
    let renderer = cx.svg_renderer();
    let svg = renderer
        .parse_svg(include_bytes!("../assets/Riposte.svg"))
        .ok()?;
    // Sampling the full Dock texture at toolbar size loses the antialiased edge.
    let pixels = size(LOGO_SIDE, LOGO_SIDE).to_device_pixels(scale);
    renderer.render_parsed(&svg, SvgSize::Size(pixels)).ok()
}

pub fn toolbar_logo(window: &mut Window, cx: &mut App) -> Div {
    let scale = window.scale_factor();
    let logo = window.use_keyed_state(("toolbar-logo", scale.to_bits()), cx, |_, cx| {
        render_logo(scale, cx)
    });
    div()
        .size(LOGO_SIDE)
        .flex_shrink_0()
        .when_some(logo.read(cx).clone(), |e, frame| {
            e.child(img(frame).size_full())
        })
}

macro_rules! path {
    ($d:literal) => {
        concat!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="none" stroke="black" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" d=""#, $d, r#""/></svg>"#).as_bytes()
    };
}

#[derive(Clone, Copy)]
pub enum Glyph {
    Inbox,
    All,
    Shield,
    Package,
    Sun,
    Moon,
    Keys,
    Gear,
    Search,
    Clear,
    Close,
    Down,
    External,
    Approved,
    Resolved,
    Alert,
    Commit,
    Review,
    Comment,
    ReviewRequested,
    Dismissed,
    Ready,
    Terminal,
    Clock,
    File,
    Branch,
    Merge,
    Chart,
    Download,
    Sliders,
    Bell,
    Refresh,
    More,
}

impl Glyph {
    pub fn draw(self, side: f32, color: u32) -> gpui_cn::Icon {
        let data = match self {
            Self::Inbox => path!("M3 13 6 4h12l3 9v7H3Zm0 0h5l2 3h4l2-3h5"),
            Self::All => path!("M3 5h18M3 12h18M3 19h18"),
            Self::Shield => path!("M12 2c2 2 6 3.2 8 3.5v6q0 6-8 10-8-4-8-10v-6Q9 4.5 12 2Z"),
            Self::Package => path!("m3 7 9-5 9 5v10l-9 5-9-5ZM3 7l9 5 9-5M12 12v10M7 5l9 5"),
            Self::Sun => path!(
                "M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5M17.5 17.5 19 19M5 19l1.5-1.5M17.5 6.5 19 5 M16.5 12a4.5 4.5 0 1 1-9 0 4.5 4.5 0 0 1 9 0Z"
            ),
            Self::Moon => path!("M20 15.4A9.1 9.1 0 0 1 8.6 4a8.8 8.8 0 1 0 11.4 11.4Z"),
            Self::Keys => path!(
                "M4 5h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM6 9h.1m3.9 0h.1m3.9 0h.1m3.9 0h.1M6 12h.1m3.9 0h.1m3.9 0h.1m3.9 0h.1M9 15h6"
            ),
            Self::Gear => path!(
                "M10 2h4l.7 2.7 2 .9 2.6-1.1 2.1 3.6-2 2 .2 2.4 2.2 1.7-2 3.8-2.8-.6-2 1.4-.5 3H10l-.7-2.9-2.2-1.3-2.8.6-2.1-3.8 2.1-1.9v-2.3L2.4 8l2.2-3.6 2.6 1.1 2.2-1ZM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0Z"
            ),
            Self::Search => path!("M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0ZM15 15l6 6"),
            Self::Clear => path!("M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0ZM9 9l6 6m0-6-6 6"),
            Self::Close => path!("M6 6l12 12M6 18 18 6"),
            Self::Down => path!("M5 9l7 7 7-7"),
            Self::External => path!("M6 18 18 6H8m10 0v10"),
            Self::Approved => path!("M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0ZM8 12l3 3 5-6"),
            Self::Resolved => path!("M5 13l4 4L19 7"),
            Self::Alert => path!("M12 6v7m0 4h.01"),
            Self::Commit => path!("M2 12h5m10 0h5M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0Z"),
            Self::Review => path!("M4 4h16v13H9l-5 4ZM8 9h8m-8 4h5"),
            Self::Comment => path!("M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2Z"),
            Self::ReviewRequested => path!(
                "M16 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2M8.5 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8ZM20 8v6m3-3h-6"
            ),
            Self::Dismissed => path!("M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0ZM5.6 5.6l12.8 12.8"),
            Self::Ready => {
                path!(
                    "M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6-10-6-10-6ZM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z"
                )
            }
            Self::Terminal => path!("m4 5 7 7-7 7m9-1h7"),
            Self::Clock => path!("M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0ZM12 7v5l3 2"),
            Self::File => path!("M6 2h8l5 5v15H5V2Zm8 0v6h5M9 13h6m-6 4h5"),
            Self::Branch => path!(
                "M6 4v11m3 3a3 3 0 1 1-6 0 3 3 0 1 1 6 0ZM18 9c0 6-4 9-9 9M21 6a3 3 0 1 1-6 0 3 3 0 1 1 6 0Z"
            ),
            Self::Merge => path!(
                "M6 8v8M6 8c0 6 12 2 12 8M9 5a3 3 0 1 1-6 0 3 3 0 1 1 6 0ZM9 19a3 3 0 1 1-6 0 3 3 0 1 1 6 0ZM21 19a3 3 0 1 1-6 0 3 3 0 1 1 6 0Z"
            ),
            Self::Chart => path!("M6 20V14M12 20V4M18 20V10"),
            Self::Download => {
                path!("M12 3v12m0 0-4-4m4 4 4-4M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2")
            }
            Self::Sliders => path!(
                "M3 6h4m4 0h10M3 12h10m4 0h4M3 18h4m4 0h10M7 4h4v4H7ZM13 10h4v4h-4ZM7 16h4v4H7Z"
            ),
            Self::Bell => {
                path!("M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9M13.73 21a2 2 0 0 1-3.46 0")
            }
            Self::Refresh => path!("M21 5v6h-6M3 19v-6h6M5 8a8 8 0 0 1 15 2M4 14a8 8 0 0 0 15 2"),
            Self::More => path!("M5 12h.2M12 12h.2M19 12h.2"),
        };
        gpui_cn::Icon::from_bytes(data)
            .size(px(side))
            .text_color(rgb(color))
    }
}
