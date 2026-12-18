//! The page around the canvas (`web/index.html`): the state its loading screen follows,
//! the commands its buttons and search box queue, the compass needle, the search's mark and
//! the scene's entities drawn over the globe. Elements are found by id each time; the page owns them.
use wasm_bindgen::JsCast as _;

fn document() -> Option<web_sys::Document> {
    web_sys::window()?.document()
}

/// `<body data-state=…>` selects the page's loading, ready or unavailable state.
pub fn set_state(state: &str) {
    if let Some(body) = document().and_then(|document| document.body()) {
        let _ = body.set_attribute("data-state", state);
    }
}

pub fn set_terrain_refining(refining: bool) {
    if let Some(body) = document().and_then(|document| document.body()) {
        if refining {
            let _ = body.set_attribute("data-tiles", "refining");
        } else {
            let _ = body.remove_attribute("data-tiles");
        }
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

/// The clipboard request from the button waits for the address of the next frame.
fn copy_callback() -> Option<(web_sys::Window, js_sys::Function)> {
    let window = web_sys::window()?;
    let callback = js_sys::Reflect::get(&window, &"earthCopy".into())
        .ok()?
        .dyn_into()
        .ok()?;
    Some((window, callback))
}

pub fn copy_pending() -> bool {
    copy_callback().is_some()
}

pub fn complete_copy() {
    if let Some((window, callback)) = copy_callback() {
        let _ = callback.call0(&window);
    }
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

thread_local! {
    /// Each entity's label as last measured: its text, and its drawn width and height.
    static LABEL_SIZES: std::cell::RefCell<std::collections::BTreeMap<String, (String, f32, f32)>> =
        std::cell::RefCell::default();
}

/// An entity's element under `#entities`, a dot and a label, made the first time.
fn entity_element(document: &web_sys::Document, id: &str) -> Option<web_sys::Element> {
    let element_id = format!("entity-{id}");
    if let Some(element) = document.get_element_by_id(&element_id) {
        return Some(element);
    }
    let layer = document.get_element_by_id("entities")?;
    let entity = document.create_element("div").ok()?;
    let dot = document.create_element("span").ok()?;
    let text = document.create_element("span").ok()?;
    let _ = entity.set_attribute("class", "entity");
    let _ = entity.set_attribute("id", &element_id);
    let _ = entity.set_attribute("data-id", id);
    let _ = dot.set_attribute("class", "dot");
    let _ = text.set_attribute("class", "label");
    let _ = entity.append_child(&dot);
    let _ = entity.append_child(&text);
    let _ = layer.append_child(&entity);
    Some(entity)
}

/// The drawn width and height of entity `id`'s label reading `text`, CSS pixels: measured
/// with the label shown the first time and whenever its text changes, then remembered.
/// `place_entity` sets the element's state after, in the same frame, before anything draws.
pub fn label_size(id: &str, text: &str) -> Option<(f32, f32)> {
    let known = LABEL_SIZES.with(|sizes| {
        sizes
            .borrow()
            .get(id)
            .filter(|(measured, ..)| measured == text)
            .map(|(_, width, height)| (*width, *height))
    });
    if known.is_some() {
        return known;
    }
    let document = document()?;
    let element = entity_element(&document, id)?;
    let label: web_sys::HtmlElement = element.last_element_child()?.dyn_into().ok()?;
    label.set_text_content(Some(text));
    let _ = element.remove_attribute("hidden");
    let _ = element.set_attribute("class", "entity");
    // Whole pixels, rounded; one more keeps the box from falling short.
    let size = (
        label.offset_width() as f32 + 1.0,
        label.offset_height() as f32 + 1.0,
    );
    LABEL_SIZES.with(|sizes| {
        sizes
            .borrow_mut()
            .insert(id.to_owned(), (text.to_owned(), size.0, size.1))
    });
    Some(size)
}

/// Place an entity's dot and label at `at`, CSS pixels from the top left, or hide it; its
/// element under `#entities` is made the first time. A selected entity is marked, a tinted
/// one's dot and label take its tint, `#rrggbb`, and one not `labelled` shows its dot alone.
pub fn place_entity(
    id: &str,
    label: Option<&str>,
    tint: Option<&str>,
    labelled: bool,
    at: Option<(f32, f32)>,
    selected: bool,
) {
    let Some(document) = document() else {
        return;
    };
    let Some(element) = entity_element(&document, id) else {
        return;
    };
    if let Some(text) = element.last_element_child() {
        let wanted = label.unwrap_or(id);
        if text.text_content().as_deref() != Some(wanted) {
            text.set_text_content(Some(wanted));
        }
    }
    let class = match (selected, labelled) {
        (true, true) => "entity selected",
        (true, false) => "entity selected bare",
        (false, true) => "entity",
        (false, false) => "entity bare",
    };
    if element.get_attribute("class").as_deref() != Some(class) {
        let _ = element.set_attribute("class", class);
    }
    match at {
        Some((x, y)) => {
            let _ = element.remove_attribute("hidden");
            let _ = element.set_attribute(
                "style",
                &format!(
                    "{}transform: translate({x:.1}px, calc({y:.1}px - 50%))",
                    tint.map(|tint| format!("--tint: {tint}; "))
                        .unwrap_or_default()
                ),
            );
        }
        None => {
            let _ = element.set_attribute("hidden", "");
        }
    }
}

/// Remove an entity's dot and label.
pub fn remove_entity(id: &str) {
    LABEL_SIZES.with(|sizes| sizes.borrow_mut().remove(id));
    if let Some(element) =
        document().and_then(|document| document.get_element_by_id(&format!("entity-{id}")))
    {
        element.remove();
    }
}

/// The labels button shows whether every label is on.
pub fn set_labels_button(on: bool) {
    if let Some(button) = document().and_then(|document| document.get_element_by_id("labels")) {
        let _ = button.set_attribute("aria-pressed", if on { "true" } else { "false" });
    }
}

/// One entry of the camera menu: its text, the command choosing it queues, and whether it
/// is the camera now.
pub struct MenuItem {
    pub title: String,
    pub command: String,
    pub current: bool,
}

/// Fill the camera menu, `#camera-list`, under a heading that names the selected entity.
pub fn set_cameras(heading: &str, items: &[MenuItem]) {
    let Some(document) = document() else {
        return;
    };
    if let Some(title) = document.get_element_by_id("camera-title") {
        title.set_text_content(Some(heading));
    }
    let Some(list) = document.get_element_by_id("camera-list") else {
        return;
    };
    list.set_inner_html("");
    for item in items {
        let (Ok(entry), Ok(button)) = (
            document.create_element("li"),
            document.create_element("button"),
        ) else {
            return;
        };
        let _ = button.set_attribute("type", "button");
        let _ = button.set_attribute("data-command", &item.command);
        if item.current {
            let _ = button.set_attribute("aria-current", "true");
        }
        button.set_text_content(Some(&item.title));
        let _ = entry.append_child(&button);
        let _ = list.append_child(&entry);
    }
}

/// The query parameter `name` of the page's address.
pub fn query(name: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    web_sys::UrlSearchParams::new_with_str(&search)
        .ok()?
        .get(name)
}
