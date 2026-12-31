//! Heyra Bench: hear how speech models do, on public clips and on your own voice.
//!
//! One program: opened normally it's the app; as `worker <command ...>` it is the command
//! line, which the app starts as a separate process so a model that crashes can't take
//! the window with it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod bench;
mod blind;
mod languages;
mod listen;
mod marks;
mod models_view;
mod noise;
mod player;
mod recorder;
mod results;
mod shell;
mod theme;
mod voice;

use std::borrow::Cow;

use gpui::{App, AppContext, Application, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, actions, px, size};

actions!(heyra_bench, [Quit]);

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "worker") {
        args.remove(0);
        return bench_core::main(args);
    }
    Application::new().run(|cx: &mut App| {
        cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None), KeyBinding::new("cmd-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx| if cx.windows().is_empty() { cx.quit() }).detach();
        let _ = cx.text_system().add_fonts(vec![
            Cow::Borrowed(include_bytes!("../assets/fonts/SpaceGrotesk-Regular.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/SpaceGrotesk-Medium.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/SpaceGrotesk-Bold.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/MartianMono-StdRg.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/MartianMono-StdMd.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/Outland-Bold.otf").as_slice()),
        ]);
        let bounds = gpui::Bounds::centered(None, size(px(1280.), px(820.)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(960.), px(640.))),
                // Linux: matches the .desktop file, for the icon.
                app_id: Some("heyra-bench".into()),
                titlebar: Some(TitlebarOptions { title: Some("Heyra Bench".into()), ..Default::default() }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| shell::Shell::new(window, cx)),
        );
        if let Err(e) = opened {
            eprintln!("couldn't open the window: {e}");
            cx.quit();
        }
        cx.activate(true);
    });
}
