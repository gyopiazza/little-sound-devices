mod app;
mod ui;

use std::sync::Arc;

use app::DawApp;
use daw_host::RackPluginHost;
use gpui_kit::{
    component::{Theme, ThemeMode},
    *,
};

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let host = Arc::new(RackPluginHost::new());
            let bounds = Bounds::centered(None, size(px(1360.0), px(840.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(900.0), px(560.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Sonomori DAW — Arrangement".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| DawApp::new(host, window, cx))
            })
            .expect("failed to open DAW window");
        });
}
