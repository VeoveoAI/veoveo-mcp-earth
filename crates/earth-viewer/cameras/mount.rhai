// At one of its entity's mounts, turning with it, roll included. Drag looks around from
// the mount, and the wheel narrows or widens the view.
fn title() { "Mount" }

fn options(scene, target) {
    if target == () { return []; }
    let entity = scene.entities[target];
    if entity == () { return []; }
    entity.mounts
}

fn start(scene, target, option) {
    if target == () || option == () { return (); }
    #{target: target, mount: option, yaw: 0.0, rise: 0.0, zoom: 1.0}
}

fn frame(input, scene) {
    let entity = scene.entities[this.target];
    if entity == () { return (); }
    let seat = mount(entity, this.mount);
    if seat == () { return (); }
    this.yaw = clamp(this.yaw - input.drag.x * 0.15, -170.0, 170.0);
    this.rise = clamp(this.rise - input.drag.y * 0.15, -85.0, 85.0);
    this.zoom = clamp(this.zoom * exp(-input.wheel * 0.1), 0.1, 2.5);
    look_around(seat, this.yaw, this.rise, seat.fov * this.zoom)
}
