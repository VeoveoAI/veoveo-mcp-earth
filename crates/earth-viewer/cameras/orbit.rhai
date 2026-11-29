// Around its entity, keeping north where it is. Drag orbits and the wheel zooms around the
// entity.
fn title() { "Orbit" }

fn start(scene, target, option) {
    if target == () { return (); }
    if scene.entities[target] == () { return (); }
    #{target: target, range: 250.0, heading: scene.camera.heading, pitch: -25.0}
}

fn frame(input, scene) {
    let entity = scene.entities[this.target];
    if entity == () { return (); }
    this.heading -= input.drag.x * 0.25;
    this.pitch = clamp(this.pitch - input.drag.y * 0.25, -89.0, 10.0);
    this.range = clamp(this.range * exp(-input.wheel * 0.15), 5.0, 100000.0);
    look_at(entity.lat, entity.lon, entity.alt, this.range, this.heading, this.pitch)
}
