// An aircraft circling Stockholm City Hall, 1.5 km out and 600 m up at 70 m/s, banked
// into the turn. `model()` is the model the driver was given with `--model`.
fn entities() {
    [#{id: "rq180", label: "RQ-180", model: model(), props: #{speed: 70}}]
}

fn pose(id, t) {
    let lat = 59.3275;
    let lon = 18.0546;
    let radius = 1500.0;
    let speed = 70.0;
    let around = (speed * t / radius).to_degrees() % 360.0;
    let at = destination(lat, lon, around, radius);
    #{
        lat: at.lat, lon: at.lon, alt: 600.0,
        heading: (around + 90.0) % 360.0, pitch: 0.0,
        roll: atan(speed * speed / (9.81 * radius)).to_degrees()
    }
}
