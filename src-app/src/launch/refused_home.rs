use super::migration::{card, centered};
use super::*;
use crate::settings::components::{modal_footer, modal_header, secondary_button};
use paneflow_home::RefusedHome;

const REFUSED_LAUNCH: i32 = 78;

fn exit_code(args: &[String]) -> i32 {
    match Invocation::of(args) {
        None => REFUSED_LAUNCH,
        Some(Invocation::Unknown) if is_handed_over(args) => REFUSED_LAUNCH,
        Some(_) => cli_launch::REFUSED_HOME,
    }
}

pub(super) fn exit(args: &[String], refused: &RefusedHome) -> ! {
    eprintln!("paneflow: {refused}");
    if opens_a_window(args) {
        #[cfg(windows)]
        detach_lonely_windows_console_for_gui_launch(false);
        show(refused.to_string());
    }
    std::process::exit(exit_code(args))
}

fn is_handed_over(args: &[String]) -> bool {
    let handed_over = args.iter().any(|arg| arg == "--update-and-exit");
    #[cfg(windows)]
    let handed_over = handed_over
        || external_open::is_open_url_helper_invocation(args)
        || update::windows::msi::is_relay_invocation(args);
    handed_over
}

fn opens_a_window(args: &[String]) -> bool {
    Invocation::of(args).is_none() && !is_handed_over(args)
}

fn show(reason: String) {
    application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            cx.on_app_quit(|_| async { std::process::exit(REFUSED_LAUNCH) })
                .detach();
            if let Err(error) = assets::Assets.load_fonts(cx) {
                eprintln!("paneflow: cannot load the interface fonts: {error}");
            }
            let config = paneflow_config::schema::PaneFlowConfig::default();
            crate::theme::set_active_theme(None);
            let opening = open_main_window(cx, config, |window, cx| mount(reason, window, cx));
            cx.spawn(async move |cx| {
                let opened = opening.await;
                cx.update(|cx| match opened {
                    Ok(_) => cx.activate(true),
                    Err(_) => cx.quit(),
                });
            })
            .detach();
        });
}

fn mount(reason: String, window: &mut Window, cx: &mut App) -> Entity<Refused> {
    let focus = cx.focus_handle();
    focus.focus(window, cx);
    window.on_window_should_close(cx, |_, cx| {
        cx.quit();
        true
    });
    cx.new(|_| Refused { reason, focus })
}

struct Refused {
    reason: String,
    focus: FocusHandle,
}

impl Refused {
    fn leave(event: &gpui::KeyDownEvent, _: &mut Window, cx: &mut App) {
        if matches!(event.keystroke.key.as_str(), "escape" | "enter") {
            cx.quit();
        }
    }
}

impl Render for Refused {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let ui = crate::theme::active_palette();
        let content = div()
            .child(modal_header(
                ui,
                "Paneflow cannot start",
                self.reason.clone(),
            ))
            .child(modal_footer().child(secondary_button(
                "quit-refused-home",
                "Quit",
                ui,
                |_, _, cx| cx.quit(),
            )));
        centered(ui).child(
            card("refused-home", ui, content)
                .track_focus(&self.focus)
                .on_key_down(Self::leave),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::opens_a_window;

    #[test]
    fn only_a_launch_of_the_window_shows_the_refusal_in_a_window() {
        let opens = |args: &[&str]| {
            let args: Vec<String> = std::iter::once("paneflow")
                .chain(args.iter().copied())
                .map(str::to_owned)
                .collect();
            opens_a_window(&args)
        };
        assert!(opens(&[]));
        for args in [
            &["ls"][..],
            &["--update-and-exit"],
            &["__internal", "dial-stdio"],
            &["hooks", "setup"],
        ] {
            assert!(!opens(args), "{args:?}");
        }
    }
}
