// Around its entity, keeping north where it is. Drag orbits and the wheel zooms around the
// entity.
fn title() { "Orbit" }

fn start(scene, target, option) {
    if target == () { return (); }
    if scene.entities[target] == () { return (); }
    #{target: target, range: 250.0, minimum: 5.0, maximum: 100000.0,
      heading: scene.camera.heading, pitch: -25.0}
}

// The private simulation camera supplies only a measured position each frame.
fn focus(heading, range, minimum, maximum) {
    #{target: (), range: range, minimum: minimum, maximum: maximum,
      heading: heading, pitch: -32.0}
}

fn frame(input, scene) {
    let position = scene;
    if this.target != () {
        let entity = scene.entities[this.target];
        if entity == () { return (); }
        position = entity.position;
    }
    this.heading -= input.drag.x * 0.25;
    this.pitch = clamp(this.pitch - input.drag.y * 0.25, -89.0, 10.0);
    this.range = clamp(this.range * exp(-input.wheel * 0.15), this.minimum, this.maximum);
    look_at(position, this.range, this.heading, this.pitch)
}
