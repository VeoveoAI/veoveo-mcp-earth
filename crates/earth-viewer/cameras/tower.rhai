// Where the camera was when chosen, turning to keep its entity at the centre. The wheel
// narrows or widens the view.
fn title() { "Tower" }

fn start(scene, target, option) {
    if target == () { return (); }
    if scene.entities[target] == () { return (); }
    let camera = scene.camera;
    camera.fov = 50.0;
    #{target: target, camera: camera}
}

fn frame(input, scene) {
    let entity = scene.entities[this.target];
    if entity == () { return (); }
    let camera = this.camera;
    camera.fov = clamp(camera.fov * exp(-input.wheel * 0.1), 2.0, 100.0);
    let across = distance(camera.position, entity.position);
    camera.heading = bearing(camera.position, entity.position);
    camera.pitch = atan2(entity.alt - camera.alt, across).to_degrees();
    camera.roll = 0.0;
    this.camera = camera;
    camera
}
