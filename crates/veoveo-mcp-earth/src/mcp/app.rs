//! The App, `ui://earth/globe`: one self-contained document with veoveo-hub-ui's bridge,
//! which shows a view and opens the globe there with `ui/open-link`. It frames nothing.
use veoveo_hub_sdk::apps::AppHtml;

/// The App's address.
pub const APP_URI: &str = "ui://earth/globe";
/// The App's title.
pub(super) const APP_TITLE: &str = "Earth";

const DOCUMENT: &str = include_str!("../../assets/globe.html");
const SCRIPT_MARK: &str = "/*APP_SCRIPT*/";

/// The App's document, with the Hub UI's bridge in place of its mark.
pub fn app_document() -> std::io::Result<AppHtml> {
    AppHtml::new(DOCUMENT.replacen(SCRIPT_MARK, veoveo_hub_ui::APP_SCRIPT, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_document_carries_the_bridge_once_and_loads_nothing() {
        assert_eq!(DOCUMENT.matches(SCRIPT_MARK).count(), 1);
        let html = DOCUMENT.replacen(SCRIPT_MARK, veoveo_hub_ui::APP_SCRIPT, 1);
        assert!(html.contains("const veoveoApp"));
        assert!(!html.contains(SCRIPT_MARK));
        for remote in ["src=", "href=", "<iframe", "import ", "fetch("] {
            assert!(!html.contains(remote), "{remote}");
        }
        assert!(app_document().is_ok());
    }
}
