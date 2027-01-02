// SPDX-License-Identifier: MIT OR Apache-2.0
use replen_base::replen_ui::document::{SurfaceFeatures, UiDocument, UiSurface, fixtures};
use replen_base::replen_ui::regions::{
    DISPLAYED_REGIONS, merge_overlay, overlay_from_nodes, resolve_merged_for_surface,
};
use replen_base::replen_ui::theme::{Theme, ThemeCatalog, ThemeError};
use replen_base::replen_ui::tokens::{
    AnsiColour, ButtonVariant, MotionPreference, MotionSpeed, SemanticCellKind, StatusTone,
    TOKEN_ROLE_NAMES, TokenSnapshot, motion_duration_ms, snapshot, snapshot_json,
};
use serde_json::{Value, json};

#[test]
fn snapshot_is_deterministic_and_covers_every_primitive() {
    let catalog = ThemeCatalog::bundled();
    catalog
        .validate()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "bundled themes validate"));
    for name in ["ayu-dark", "ayu-light", "tokyo-night"] {
        let theme = catalog
            .get(name)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "bundled theme"));
        let snap = snapshot(theme);
        assert_eq!(snap.schema, "replen.ui-tokens.v1");
        assert_eq!(snap.theme, name);
        assert_eq!(snap.dark, name != "ayu-light");
        for role in TOKEN_ROLE_NAMES {
            assert_eq!(
                snap.roles.get(role).map(String::as_str),
                theme.tokens.role(role),
                "{name} role {role}"
            );
        }
        assert_scales(&snap);
        assert_surfaces(&snap, theme);
        let first =
            snapshot_json(theme).unwrap_or_else(|error| panic!("{}: {error:?}", "snapshot json"));
        let second = snapshot_json(theme)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "snapshot json repeat"));
        assert_eq!(first, second, "{name} snapshot deterministic");
        assert!(first.contains("\"schema\": \"replen.ui-tokens.v1\""));
        let css = replen_base::replen_ui::tokens::css_custom_properties(theme);
        assert!(css.contains(&format!("[data-theme='{name}']")));
        for role in TOKEN_ROLE_NAMES {
            let value = theme
                .tokens
                .role(role)
                .unwrap_or_else(|| panic!("{}", "role"));
            assert!(
                css.contains(&format!("--{role}: {value};")),
                "{name} css missing {role}"
            );
        }
        assert!(css.contains(if theme.dark {
            "color-scheme: dark;"
        } else {
            "color-scheme: light;"
        }));
    }
}

fn assert_scales(snap: &TokenSnapshot) {
    assert_eq!(snap.spacing_px, vec![0, 4, 8, 12, 16, 24, 32, 48]);
    assert_eq!(snap.radius_desktop_px, 10);
    assert_eq!(snap.radius_chrome_px, 2);
    assert_eq!(snap.focus.width_px, 2);
    assert_eq!(snap.focus.offset_px, 2);
    assert_eq!(snap.touch_target_min_px, 44);
    assert_eq!(snap.keyboard_target_min_px, 24);
    assert_eq!(snap.motion.fast_ms, 120);
    assert_eq!(snap.motion.normal_ms, 160);
    assert_eq!(snap.motion.slow_ms, 200);
    assert_eq!(snap.motion.reduced_motion_ms, 0);
    assert_eq!(snap.motion.easing, "ease-out");
    assert_eq!(
        motion_duration_ms(MotionSpeed::Normal, MotionPreference::Full),
        160
    );
    assert_eq!(
        motion_duration_ms(MotionSpeed::Slow, MotionPreference::Reduced),
        0
    );
    assert_eq!(snap.typography.prose.line_height, "1.4");
    assert_eq!(snap.typography.code.line_height, "1.2");
    assert!(snap.typography.code.tabular_numerals);
    assert_eq!(snap.responsive.web_mobile_max_px, 767);
    assert_eq!(snap.responsive.web_desktop_min_px, 1280);
    assert_eq!(snap.responsive.gui_sizes.len(), 3);
    assert_eq!(snap.responsive.dpi_scales.len(), 3);
}

fn assert_surfaces(snap: &TokenSnapshot, theme: &Theme) {
    assert_eq!(snap.statuses.len(), StatusTone::ALL.len());
    for tone in StatusTone::ALL {
        let style = &snap.statuses[tone.as_str()];
        assert_eq!(style.role, tone.token_role());
        assert_eq!(
            style.colour,
            *theme
                .tokens
                .role(tone.token_role())
                .unwrap_or_else(|| panic!("called unwrap on None"))
        );
        assert_ne!(style.label, "");
        assert_ne!(style.glyph, "");
    }

    assert_eq!(snap.ansi.len(), 16);
    for (index, colour) in AnsiColour::ALL.into_iter().enumerate() {
        let style = &snap.ansi[colour.as_str()];
        assert_eq!(
            style.code,
            u8::try_from(index).unwrap_or_else(|error| panic!("{}: {error:?}", "index"))
        );
        assert_eq!(style.role, colour.token_role());
        assert_eq!(
            style.colour,
            *theme
                .tokens
                .role(colour.token_role())
                .unwrap_or_else(|| panic!("called unwrap on None"))
        );
        assert_eq!(AnsiColour::from_code(style.code), Some(colour));
    }

    assert_eq!(snap.cells.len(), SemanticCellKind::ALL.len());
    let diff = &snap.cells["diff"];
    assert_eq!(
        diff.diff_add_colour.as_deref(),
        Some(theme.tokens.diff_add.as_str())
    );
    assert_eq!(
        diff.diff_remove_colour.as_deref(),
        Some(theme.tokens.diff_remove.as_str())
    );
    assert!(snap.cells["table"].diff_add_colour.is_none());

    assert_eq!(snap.buttons.len(), ButtonVariant::ALL.len());
    let primary = &snap.buttons["primary"];
    assert_eq!(primary.bg_role, "accent");
    assert_eq!(primary.focus_ring_px, 2);
    assert_eq!(primary.radius_px, 10);
    assert_eq!(snap.buttons["disabled"].fg_role, "faint");

    assert_eq!(snap.badges.len(), StatusTone::ALL.len());
    for tone in StatusTone::ALL {
        let badge = &snap.badges[tone.as_str()];
        assert_eq!(badge.fg_role, tone.token_role());
        assert_eq!(badge.bg_role, "surface-raised");
        assert_eq!(badge.label, tone.label());
        assert_eq!(badge.glyph, tone.glyph());
    }
}

#[test]
fn contrast_focus_and_alternate_theme_thresholds_pass() {
    let catalog = ThemeCatalog::bundled();
    assert!(
        !catalog
            .get("ayu-light")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "ayu-light"))
            .dark
    );
    for (theme_name, foreground, background, minimum) in [
        ("ayu-dark", "text", "bg", 4.5),
        ("ayu-dark", "text", "surface", 4.5),
        ("ayu-dark", "focus", "bg", 3.0),
        ("ayu-dark", "focus", "surface", 3.0),
        ("ayu-light", "text", "bg", 4.5),
        ("ayu-light", "focus", "bg", 3.0),
        ("ayu-light", "focus", "surface", 3.0),
        ("tokyo-night", "text", "bg", 4.5),
        ("tokyo-night", "focus", "surface", 3.0),
    ] {
        let theme = catalog
            .get(theme_name)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "theme"));
        let ratio = theme
            .tokens
            .contrast(foreground, background)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "contrast"));
        assert!(
            ratio >= minimum,
            "{theme_name} {foreground}/{background} = {ratio:.2} < {minimum}"
        );
    }
}

#[test]
fn theme_override_validation_fails_closed() {
    let catalog = ThemeCatalog::bundled();
    let mut low_focus = catalog
        .get("ayu-dark")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "ayu-dark"))
        .clone();
    low_focus.name = String::from("low-focus");
    low_focus.tokens.focus = low_focus.tokens.bg.clone();
    let error = catalog
        .clone()
        .with_extra(vec![low_focus])
        .err()
        .unwrap_or_else(|| panic!("{}", "low focus contrast must fail"));
    assert!(
        matches!(error, ThemeError::LowContrast { .. }),
        "unexpected error: {error}"
    );

    let mut bad_colour = catalog
        .get("ayu-dark")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "ayu-dark"))
        .clone();
    bad_colour.name = String::from("bad-colour");
    bad_colour.tokens.accent = String::from("red");
    let error = catalog
        .with_extra(vec![bad_colour])
        .err()
        .unwrap_or_else(|| panic!("{}", "bad colour must fail"));
    assert!(
        matches!(error, ThemeError::BadColour { .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn pp11_fixtures_and_token_hints_validate_and_fail_closed() {
    for fixture in [
        fixtures::REGIONS,
        fixtures::RESPONSIVE_PANELS,
        fixtures::SESSION_TABS,
        fixtures::CROSS_SURFACE,
    ] {
        UiDocument::parse_str(fixture)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "PP-11 fixture remains valid"));
    }
    let default: Value = serde_json::from_str(fixtures::REGIONS)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "regions fixture json"));
    let snapshot = json!({
        "open_sessions": [{"id": "a", "title": "First", "status": "complete", "active": true}],
        "sessions": [{"id": "a", "title": "First", "status": "complete", "active": true}],
        "workspace": {"name": "replen", "path": "/workspace/replen"}
    });
    for surface in UiSurface::ALL {
        let document = UiDocument::parse_value(&default)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "regions document"));
        let resolved = document
            .resolve(&snapshot, &SurfaceFeatures::new(surface))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "resolve PP-11 regions"));
        assert!(!resolved.has_fallback(), "{surface:?} fallback");
    }
    let valid = overlay_from_nodes(&json!([
        {
            "id": "plugin.tokens",
            "kind": "card",
            "title": "Plugin token panel",
            "hints": {
                "web.theme": "ayu-light",
                "web.token.accent": "link",
                "tui.token.bg": "surface",
                "gui.token.focus": "accent",
                "gui.aria-label": "Plugin token panel"
            }
        }
    ]))
    .unwrap_or_else(|error| panic!("{}: {error:?}", "valid semantic token hints"));
    let merged =
        merge_overlay(&valid).unwrap_or_else(|error| panic!("{}: {error:?}", "merge overlay"));
    assert_eq!(merged.appended, vec![String::from("plugin.tokens")]);
    let node = merged
        .document
        .root
        .find("plugin.tokens")
        .unwrap_or_else(|| panic!("{}", "node"));
    assert_eq!(
        node.hints.get("web.theme").map(String::as_str),
        Some("ayu-light")
    );
    assert_eq!(
        node.hints.get("web.token.accent").map(String::as_str),
        Some("link")
    );
    for surface in UiSurface::ALL {
        resolve_merged_for_surface(&merged, &snapshot, surface)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "resolve merged"));
    }
    assert_eq!(
        DISPLAYED_REGIONS
            .iter()
            .filter(|spec| merged.document.root.find(spec.id).is_some())
            .count(),
        DISPLAYED_REGIONS.len()
    );

    for hints in [
        json!({"web.token.nope": "link"}),
        json!({"web.token.accent": "#ff0000"}),
        json!({"web.theme": "no-such-theme"}),
        json!({"web.token": "accent"}),
        json!({"tui.token.bg": "not-a-role"}),
    ] {
        let result = UiDocument::parse_value(&json!({
            "schema_version": 1,
            "root": {"id": "ordinary.card", "kind": "card", "hints": hints}
        }));
        let error = result
            .err()
            .unwrap_or_else(|| panic!("{}", "invalid override must fail closed"));
        assert_eq!(error.code(), "document.invalid_field", "{hints}: {error}");
    }
}
