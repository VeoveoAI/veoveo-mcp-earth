// Behind and above its entity, turning with its heading over half a second and ignoring
// its roll. Drag orbits and the wheel zooms around the entity.
fn title() { "Follow" }

fn start(scene, target, option) {
    if target == () { return (); }
    let entity = scene.entities[target];
    if entity == () { return (); }
    #{target: target, range: 120.0, turn: 0.0, pitch: -12.0, heading: entity.heading}
}

fn frame(input, scene) {
    let entity = scene.entities[this.target];
    if entity == () { return (); }
    this.turn -= input.drag.x * 0.25;
    this.pitch = clamp(this.pitch - input.drag.y * 0.25, -89.0, 10.0);
    this.range = clamp(this.range * exp(-input.wheel * 0.15), 5.0, 100000.0);
    this.heading = ease_angle(this.heading, entity.heading, input.dt, 0.5);
    look_at(entity.lat, entity.lon, entity.alt, this.range, this.heading + this.turn, this.pitch)
}
