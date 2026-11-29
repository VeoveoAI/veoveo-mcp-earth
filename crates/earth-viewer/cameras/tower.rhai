// Where the camera was when chosen, turning to keep its entity at the centre. The wheel
// narrows or widens the view.
fn title() { "Tower" }

fn start(scene, target, option) {
    if target == () { return (); }
    if scene.entities[target] == () { return (); }
    let camera = scene.camera;
    #{target: target, lat: camera.lat, lon: camera.lon, alt: camera.alt, fov: 50.0}
}

fn frame(input, scene) {
    let entity = scene.entities[this.target];
    if entity == () { return (); }
    this.fov = clamp(this.fov * exp(-input.wheel * 0.1), 2.0, 100.0);
    let across = distance(this.lat, this.lon, entity.lat, entity.lon);
    #{
        lat: this.lat, lon: this.lon, alt: this.alt,
        heading: bearing(this.lat, this.lon, entity.lat, entity.lon),
        pitch: atan2(entity.alt - this.alt, across).to_degrees(),
        roll: 0.0, fov: this.fov
    }
}
