//! Executable DESIGN-RULES check over the app stylesheets (TASK-0.2.1).

const LIGHT_CSS: &str = include_str!("../data/style.css");
const DARK_CSS: &str = include_str!("../data/style-dark.css");

const ALLOWED_LIGHT_DEFINES: &[&str] = &[
    "@define-color linuxxy_surface @popover_bg_color;",
    "@define-color linuxxy_on_surface @popover_fg_color;",
    "@define-color linuxxy_on_surface_dim alpha(@popover_fg_color, 0.7);",
    "@define-color linuxxy_on_surface_placeholder alpha(@popover_fg_color, 0.8);",
    "@define-color linuxxy_selected @accent_color;",
    "@define-color linuxxy_on_selected #ffffff;",
    "@define-color linuxxy_match_highlight #f6d32d;",
    "@define-color linuxxy_on_match_highlight #000000;",
    "@define-color linuxxy_accent_bg @accent_bg_color;",
];

const ALLOWED_DARK_DEFINES: &[&str] = &["@define-color linuxxy_on_selected #1d1d20;"];

const ALLOWED_LITERAL_DEFINES: &[&str] = &[
    "@define-color linuxxy_on_selected #ffffff;",
    "@define-color linuxxy_match_highlight #f6d32d;",
    "@define-color linuxxy_on_match_highlight #000000;",
    "@define-color linuxxy_on_selected #1d1d20;",
];

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("*/") {
            Some(end) => rest = &after[end + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn check_file(css: &str, allowed_defines: &[&str]) -> Result<(), String> {
    let cleaned = strip_comments(css);
    for expected in allowed_defines {
        if !cleaned.lines().any(|line| line.trim() == *expected) {
            return Err(format!("missing required definition: {expected}"));
        }
    }

    for raw_line in cleaned.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("@define-color") && !allowed_defines.contains(&line) {
            return Err(format!("disallowed @define-color: {line}"));
        }
        if !ALLOWED_LITERAL_DEFINES.contains(&line)
            && (line.contains('#')
                || line.contains("rgb(")
                || line.contains("rgba(")
                || line.contains("hsl(")
                || line.contains("hsla("))
        {
            return Err(format!("disallowed colour literal: {line}"));
        }
        if line.contains("font-family") {
            return Err(format!("disallowed font-family: {line}"));
        }
        if (line.contains("font-size") || line.starts_with("font:") || line.contains(" font:"))
            && (line.contains("px") || line.contains("pt"))
        {
            return Err(format!("disallowed pixel/point font size: {line}"));
        }
        if line.contains("box-shadow") {
            return Err(format!("disallowed box-shadow: {line}"));
        }
    }
    Ok(())
}

fn check_stylesheets(light: &str, dark: &str) -> Result<(), String> {
    check_file(light, ALLOWED_LIGHT_DEFINES)?;
    check_file(dark, ALLOWED_DARK_DEFINES)?;
    Ok(())
}

#[test]
fn app_stylesheets_obey_design_rules() {
    if let Err(err) = check_stylesheets(LIGHT_CSS, DARK_CSS) {
        panic!("stylesheet rule violation: {err}");
    }
}

#[test]
fn rejects_stray_hex_and_rgb_and_bad_defines_and_font_and_shadow() {
    let bad_hex = format!("{LIGHT_CSS}\n.row {{ color: #123456; }}\n");
    assert!(check_stylesheets(&bad_hex, DARK_CSS).is_err());

    let bad_rgb = format!("{LIGHT_CSS}\n.row {{ color: rgb(1, 2, 3); }}\n");
    assert!(check_stylesheets(&bad_rgb, DARK_CSS).is_err());

    let bad_define = format!("{LIGHT_CSS}\n@define-color linuxxy_extra @accent_color;\n");
    assert!(check_stylesheets(&bad_define, DARK_CSS).is_err());

    let bad_family = format!("{LIGHT_CSS}\n.row {{ font-family: monospace; }}\n");
    assert!(check_stylesheets(&bad_family, DARK_CSS).is_err());

    let bad_size = format!("{LIGHT_CSS}\n.row {{ font-size: 12px; }}\n");
    assert!(check_stylesheets(&bad_size, DARK_CSS).is_err());

    let bad_shadow = format!("{LIGHT_CSS}\n.row {{ box-shadow: none; }}\n");
    assert!(check_stylesheets(&bad_shadow, DARK_CSS).is_err());
}
