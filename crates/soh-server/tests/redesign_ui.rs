use std::path::Path;

const INDEX: &str = include_str!("../../../assets/index.html");
const APP: &str = include_str!("../../../assets/app.js");

#[test]
fn obsidian_glass_preserves_the_existing_navigation_contract() {
    assert!(
        INDEX.contains("class=\"hybrid obsidian-glass\""),
        "the app shell must opt into the Obsidian Glass theme"
    );
    assert!(
        INDEX.contains("/assets/obsidian-glass.css"),
        "the Obsidian Glass stylesheet must be loaded"
    );

    let css_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/obsidian-glass.css");
    let css = std::fs::read_to_string(css_path).expect("Obsidian Glass stylesheet must exist");
    assert!(css.contains("--obsidian-primary: #a5b4fc"));
    assert!(
        !css.contains("!important"),
        "the new theme must not fight existing CSS with !important"
    );

    for expected in [
        "{view:'home',label:'Discover',glyph:'spark'}",
        "{view:'library',label:'Library',glyph:'library'}",
        "{view:'requests',label:'Requests',glyph:'requests'}",
        "{view:'calendar',label:'Calendar',glyph:'calendar'}",
        "{view:'wanted',label:'Wanted',glyph:'wanted'}",
        "{view:'watchlist',label:'Watchlist',glyph:'book'}",
    ] {
        assert!(
            APP.contains(expected),
            "navigation entry changed: {expected}"
        );
    }
    assert!(
        APP.contains("href=\"${url}\" data-nav=\"${view}\""),
        "existing sidebar link generation must remain in place"
    );
}
