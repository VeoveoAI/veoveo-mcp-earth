// An aircraft circling Stockholm City Hall, 1.5 km out and 600 m up at 70 m/s, banked
// into the turn. `model()` is the model the driver was given with `--model`.
fn entities() {
    let rq180 = entity("rq180");
    rq180.label = "RQ-180";
    rq180.model = model();
    rq180.props = #{speed: 70};
    [rq180]
}

fn pose(id, t) {
    let centre = position(59.3275, 18.0546);
    let radius = 1500.0;
    let speed = 70.0;
    let around = (speed * t / radius).to_degrees() % 360.0;
    let at = destination(centre, around, radius);
    at.alt = 600.0;
    pose(at, (around + 90.0) % 360.0, 0.0, atan(speed * speed / (9.81 * radius)).to_degrees())
}
