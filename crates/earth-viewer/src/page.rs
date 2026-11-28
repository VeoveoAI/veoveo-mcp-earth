//! The page around the canvas (`web/index.html`): the state its loading screen follows,
//! the commands its buttons and search box queue, the compass needle, and the markers
//! drawn over the globe. Elements are found by id each time; the page owns them.
use wasm_bindgen::JsCast as _;

fn document() -> Option<web_sys::Document> {
    web_sys::window()?.document()
}

/// `<body data-state=…>`: `ready` hides the loading screen, `failed` says it failed.
pub fn set_state(state: &str) {
    if let Some(body) = document().and_then(|document| document.body()) {
        let _ = body.set_attribute("data-state", state);
    }
}

/// The commands the page's buttons queued since the last frame, oldest first.
pub fn take_commands() -> Vec<String> {
    let Some(window) = web_sys::window() else {
        return Vec::new();
    };
    let Ok(queue) = js_sys::Reflect::get(&window, &"earthCommands".into()) else {
        return Vec::new();
    };
    let Ok(queue) = queue.dyn_into::<js_sys::Array>() else {
        return Vec::new();
    };
    let commands = queue.iter().filter_map(|value| value.as_string()).collect();
    queue.set_length(0);
    commands
}

/// A place the search box chose: its view and the label for its marker.
pub struct Flight {
    pub view: crate::camera::View,
    pub label: String,
}

/// `fly {"view":{…},"label":"…"}`, as the search box queues it.
pub fn flight(command: &str) -> Option<Flight> {
    let json = command.strip_prefix("fly ")?;
    let value = js_sys::JSON::parse(json).ok()?;
    let get =
        |object: &wasm_bindgen::JsValue, key: &str| js_sys::Reflect::get(object, &key.into()).ok();
    let view = get(&value, "view")?;
    let number = |key: &str| {
        get(&view, key)
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
    };
    let label: String = get(&value, "label")?
        .as_string()?
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    Some(Flight {
        view: crate::camera::View {
            lat: number("lat")?.clamp(-90.0, 90.0),
            lon: number("lon")?.clamp(-180.0, 180.0),
            alt: number("alt"),
            range: number("range")?.clamp(1.0, 40_000_000.0),
            heading: number("heading").unwrap_or(0.0).rem_euclid(360.0),
            pitch: number("pitch").unwrap_or(-45.0).clamp(-90.0, 0.0),
        },
        label,
    })
}

/// Turn the compass needle so that it points north while the camera faces `heading`.
pub fn set_compass(heading: f64) {
    if let Some(needle) = document().and_then(|document| document.get_element_by_id("needle")) {
        let _ = needle.set_attribute("style", &format!("transform: rotate({:.1}deg)", -heading));
    }
}

/// One element per marker under `#markers`, made once with its label as text.
pub fn make_markers(labels: &[String]) {
    let Some(document) = document() else {
        return;
    };
    let Some(layer) = document.get_element_by_id("markers") else {
        return;
    };
    layer.set_inner_html("");
    for (index, label) in labels.iter().enumerate() {
        let (Ok(marker), Ok(dot), Ok(text)) = (
            document.create_element("div"),
            document.create_element("span"),
            document.create_element("span"),
        ) else {
            return;
        };
        let _ = marker.set_attribute("class", "marker");
        let _ = marker.set_attribute("id", &format!("marker-{index}"));
        let _ = marker.set_attribute("hidden", "");
        let _ = dot.set_attribute("class", "dot");
        let _ = text.set_attribute("class", "label");
        text.set_text_content(Some(label));
        let _ = marker.append_child(&dot);
        let _ = marker.append_child(&text);
        let _ = layer.append_child(&marker);
    }
}

/// Put marker `index` at `at`, CSS pixels from the top left, or hide it.
pub fn place_marker(index: usize, at: Option<(f32, f32)>) {
    let Some(marker) =
        document().and_then(|document| document.get_element_by_id(&format!("marker-{index}")))
    else {
        return;
    };
    match at {
        Some((x, y)) => {
            let _ = marker.remove_attribute("hidden");
            let _ = marker.set_attribute(
                "style",
                &format!("transform: translate({x:.1}px, calc({y:.1}px - 50%))"),
            );
        }
        None => {
            let _ = marker.set_attribute("hidden", "");
        }
    }
}
