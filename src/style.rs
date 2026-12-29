use std::borrow::Cow;
use std::env;
use std::io::{self, Write};

const ANSI_RESET: &[u8] = b"\x1b[0m";
const ANSI_DIM: &[u8] = b"\x1b[2m";
const ANSI_GREEN: &[u8] = b"\x1b[32m";
const ANSI_RED_BOLD: &[u8] = b"\x1b[1;31m";
#[allow(dead_code)]
const ANSI_YELLOW: &[u8] = b"\x1b[33m";

const ANSI_RESET_STR: &str = "\x1b[0m";
#[allow(dead_code)]
const ANSI_GREEN_STR: &str = "\x1b[32m";
const ANSI_RED_BOLD_STR: &str = "\x1b[1;31m";
const ANSI_YELLOW_STR: &str = "\x1b[33m";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum ColorMode {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Theme {
    enabled: bool,
}

impl Theme {
    pub fn resolve(mode: ColorMode, is_tty: bool) -> Self {
        match mode {
            ColorMode::Always => Self { enabled: true },
            ColorMode::Never => Self { enabled: false },
            ColorMode::Auto => {
                let no_color = env::var_os("NO_COLOR").map(|v| v.to_string_lossy().into_owned());
                let clicolor_force =
                    env::var_os("CLICOLOR_FORCE").map(|v| v.to_string_lossy().into_owned());
                let clicolor = env::var_os("CLICOLOR").map(|v| v.to_string_lossy().into_owned());
                Self::resolve_with_env(
                    mode,
                    is_tty,
                    no_color.as_deref(),
                    clicolor_force.as_deref(),
                    clicolor.as_deref(),
                )
            }
        }
    }

    pub fn resolve_with_env(
        mode: ColorMode,
        is_tty: bool,
        no_color: Option<&str>,
        clicolor_force: Option<&str>,
        clicolor: Option<&str>,
    ) -> Self {
        let enabled = match mode {
            ColorMode::Always => true,
            ColorMode::Never => false,
            ColorMode::Auto => {
                if no_color.is_some_and(|v| !v.is_empty()) {
                    false
                } else if clicolor_force.is_some_and(|v| v != "0") {
                    true
                } else if clicolor == Some("0") {
                    false
                } else {
                    is_tty
                }
            }
        };
        Self { enabled }
    }

    #[allow(dead_code)]
    pub fn is_enabled(self) -> bool {
        self.enabled
    }

    pub fn plain() -> Self {
        Self { enabled: false }
    }

    fn write_styled<W: Write>(self, out: &mut W, prefix: &[u8], text: &[u8]) -> io::Result<()> {
        if self.enabled {
            out.write_all(prefix)?;
            out.write_all(text)?;
            out.write_all(ANSI_RESET)
        } else {
            out.write_all(text)
        }
    }

    pub fn write_dim<W: Write>(self, out: &mut W, text: &[u8]) -> io::Result<()> {
        self.write_styled(out, ANSI_DIM, text)
    }

    pub fn write_green<W: Write>(self, out: &mut W, text: &[u8]) -> io::Result<()> {
        self.write_styled(out, ANSI_GREEN, text)
    }

    pub fn write_red_bold<W: Write>(self, out: &mut W, text: &[u8]) -> io::Result<()> {
        self.write_styled(out, ANSI_RED_BOLD, text)
    }

    #[allow(dead_code)]
    pub fn write_yellow<W: Write>(self, out: &mut W, text: &[u8]) -> io::Result<()> {
        self.write_styled(out, ANSI_YELLOW, text)
    }

    fn paint_styled<'a>(self, prefix: &str, text: &'a str) -> Cow<'a, str> {
        if self.enabled {
            Cow::Owned(format!("{prefix}{text}{ANSI_RESET_STR}"))
        } else {
            Cow::Borrowed(text)
        }
    }

    pub fn paint_yellow(self, text: &str) -> Cow<'_, str> {
        self.paint_styled(ANSI_YELLOW_STR, text)
    }

    pub fn paint_red_bold(self, text: &str) -> Cow<'_, str> {
        self.paint_styled(ANSI_RED_BOLD_STR, text)
    }

    #[allow(dead_code)]
    pub fn paint_green(self, text: &str) -> Cow<'_, str> {
        self.paint_styled(ANSI_GREEN_STR, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_color_mode_is_auto() {
        assert_eq!(ColorMode::default(), ColorMode::Auto);
    }

    #[test]
    fn plain_and_default_theme_are_disabled() {
        assert!(!Theme::plain().is_enabled());
        assert!(!Theme::default().is_enabled());
        assert_eq!(Theme::plain(), Theme::default());
    }

    #[test]
    fn always_enables_regardless_of_tty_and_env() {
        assert!(
            Theme::resolve_with_env(ColorMode::Always, false, Some("1"), None, Some("0"))
                .is_enabled()
        );
        assert!(
            Theme::resolve_with_env(ColorMode::Always, true, Some("1"), Some("0"), Some("0"))
                .is_enabled()
        );
        assert!(Theme::resolve(ColorMode::Always, false).is_enabled());
    }

    #[test]
    fn never_disables_regardless_of_tty_and_env() {
        assert!(
            !Theme::resolve_with_env(ColorMode::Never, true, None, Some("1"), Some("1"))
                .is_enabled()
        );
        assert!(
            !Theme::resolve_with_env(ColorMode::Never, false, None, Some("1"), None).is_enabled()
        );
        assert!(!Theme::resolve(ColorMode::Never, true).is_enabled());
    }

    #[test]
    fn auto_follows_tty_when_no_env_vars() {
        assert!(Theme::resolve_with_env(ColorMode::Auto, true, None, None, None).is_enabled());
        assert!(!Theme::resolve_with_env(ColorMode::Auto, false, None, None, None).is_enabled());
    }

    #[test]
    fn auto_no_color_set_disables_even_with_tty_and_force() {
        assert!(
            !Theme::resolve_with_env(ColorMode::Auto, true, Some("1"), None, None).is_enabled()
        );
        assert!(
            !Theme::resolve_with_env(ColorMode::Auto, true, Some("0"), Some("1"), None)
                .is_enabled()
        );
        assert!(
            !Theme::resolve_with_env(ColorMode::Auto, false, Some("anything"), Some("1"), None)
                .is_enabled()
        );
    }

    #[test]
    fn auto_no_color_empty_is_ignored() {
        assert!(Theme::resolve_with_env(ColorMode::Auto, true, Some(""), None, None).is_enabled());
        assert!(
            !Theme::resolve_with_env(ColorMode::Auto, false, Some(""), None, None).is_enabled()
        );
        assert!(
            Theme::resolve_with_env(ColorMode::Auto, false, Some(""), Some("1"), None).is_enabled()
        );
    }

    #[test]
    fn auto_clicolor_force_enables_when_not_zero() {
        assert!(
            Theme::resolve_with_env(ColorMode::Auto, false, None, Some("1"), None).is_enabled()
        );
        assert!(
            Theme::resolve_with_env(ColorMode::Auto, false, None, Some("yes"), Some("0"))
                .is_enabled()
        );
        // CLICOLOR_FORCE=0 does not force; falls back to CLICOLOR / is_tty
        assert!(
            !Theme::resolve_with_env(ColorMode::Auto, false, None, Some("0"), None).is_enabled()
        );
        assert!(Theme::resolve_with_env(ColorMode::Auto, true, None, Some("0"), None).is_enabled());
        assert!(
            !Theme::resolve_with_env(ColorMode::Auto, true, None, Some("0"), Some("0"))
                .is_enabled()
        );
    }

    #[test]
    fn auto_clicolor_zero_disables_even_on_tty() {
        assert!(
            !Theme::resolve_with_env(ColorMode::Auto, true, None, None, Some("0")).is_enabled()
        );
        // Non-zero CLICOLOR still defers to is_tty
        assert!(Theme::resolve_with_env(ColorMode::Auto, true, None, None, Some("1")).is_enabled());
        assert!(
            !Theme::resolve_with_env(ColorMode::Auto, false, None, None, Some("1")).is_enabled()
        );
    }

    #[test]
    fn write_helpers_emit_ansi_when_enabled() {
        let theme = Theme::resolve_with_env(ColorMode::Always, false, None, None, None);

        let mut buf = Vec::new();
        theme.write_dim(&mut buf, b"abc123").unwrap();
        assert_eq!(buf, b"\x1b[2mabc123\x1b[0m");

        buf.clear();
        theme.write_green(&mut buf, b"OK").unwrap();
        assert_eq!(buf, b"\x1b[32mOK\x1b[0m");

        buf.clear();
        theme.write_red_bold(&mut buf, b"FAILED").unwrap();
        assert_eq!(buf, b"\x1b[1;31mFAILED\x1b[0m");

        buf.clear();
        theme.write_yellow(&mut buf, b"WARNING").unwrap();
        assert_eq!(buf, b"\x1b[33mWARNING\x1b[0m");
    }

    #[test]
    fn write_helpers_emit_plain_when_disabled() {
        let theme = Theme::plain();

        let mut buf = Vec::new();
        theme.write_dim(&mut buf, b"abc123").unwrap();
        assert_eq!(buf, b"abc123");

        buf.clear();
        theme.write_green(&mut buf, b"OK").unwrap();
        assert_eq!(buf, b"OK");

        buf.clear();
        theme.write_red_bold(&mut buf, b"FAILED").unwrap();
        assert_eq!(buf, b"FAILED");

        buf.clear();
        theme.write_yellow(&mut buf, b"WARNING").unwrap();
        assert_eq!(buf, b"WARNING");
    }

    #[test]
    fn paint_helpers_emit_ansi_when_enabled() {
        let theme = Theme::resolve_with_env(ColorMode::Always, false, None, None, None);

        let y = theme.paint_yellow("warn");
        assert!(matches!(y, Cow::Owned(_)));
        assert_eq!(y, "\x1b[33mwarn\x1b[0m");

        let r = theme.paint_red_bold("err");
        assert!(matches!(r, Cow::Owned(_)));
        assert_eq!(r, "\x1b[1;31merr\x1b[0m");

        let g = theme.paint_green("ok");
        assert!(matches!(g, Cow::Owned(_)));
        assert_eq!(g, "\x1b[32mok\x1b[0m");
    }

    #[test]
    fn paint_helpers_borrow_plain_when_disabled() {
        let theme = Theme::plain();

        let y = theme.paint_yellow("warn");
        assert!(matches!(y, Cow::Borrowed("warn")));

        let r = theme.paint_red_bold("err");
        assert!(matches!(r, Cow::Borrowed("err")));

        let g = theme.paint_green("ok");
        assert!(matches!(g, Cow::Borrowed("ok")));
    }

    #[test]
    fn color_mode_value_enum_variants() {
        use clap::ValueEnum;
        let variants: Vec<_> = ColorMode::value_variants()
            .iter()
            .filter_map(|v| v.to_possible_value())
            .collect();
        let names: Vec<_> = variants.iter().map(|v| v.get_name()).collect();
        assert_eq!(names, vec!["auto", "always", "never"]);
    }
}
