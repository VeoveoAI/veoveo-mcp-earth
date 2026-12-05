// Two swarms of eight over Stockholm, tinted red and blue. Each swarm circles its own centre,
// red clockwise at 600 m and blue counter-clockwise at 700 m, 2.3 km apart, so the circles
// cross twice. Each aircraft keeps a slot in its swarm's wedge, 80 m back and 90 m out per
// row, and wanders around it, turning and banking with its wandering. `model()` is the model
// the driver was given with `--model`.

fn per_side() { 8 }

fn entities() {
    let list = [];
    for side in ["red", "blue"] {
        for i in 1..=per_side() {
            let aircraft = entity(`${side}-${i}`);
            aircraft.label = if side == "red" { `Red ${i}` } else { `Blue ${i}` };
            aircraft.tint = if side == "red" { "#e8423a" } else { "#3a74e8" };
            aircraft.model = model();
            aircraft.props = #{side: side, slot: i};
            list.push(aircraft);
        }
    }
    list
}

// A side's circle: centre, radius, speed, height, and +1 clockwise or -1 counter-clockwise.
fn swarm(side) {
    if side == "red" {
        #{lat: 59.3275, lon: 18.0546, radius: 1400.0, speed: 70.0, alt: 600.0, turn: 1.0, phase: 0.0}
    } else {
        #{lat: 59.3275, lon: 18.0946, radius: 1400.0, speed: 66.0, alt: 700.0, turn: -1.0, phase: 200.0}
    }
}

fn pose(id, t) {
    let parts = id.split("-");
    let side = parts[0];
    let k = parse_int(parts[1]) - 1;
    let s = swarm(side);

    // The swarm's leader, on its circle, banked into the turn.
    let around = s.phase + s.turn * (s.speed * t / s.radius).to_degrees();
    let heading = around + s.turn * 90.0;
    let bank = s.turn * atan(s.speed * s.speed / (9.81 * s.radius)).to_degrees();
    let lead = destination(s.lat, s.lon, around, s.radius);

    // The slot: the leader, then rows behind it alternating right and left.
    let row = (k + 1) / 2;
    let out = if k % 2 == 1 { 1.0 } else { -1.0 };
    let back = -80.0 * row.to_float();
    let right = out * 90.0 * row.to_float();

    // Wandering around the slot, each aircraft on its own phase.
    let p = k.to_float() * 1.7 + if side == "red" { 0.0 } else { 0.9 };
    let wf = 0.29;
    let wr = 0.21;
    let wu = 0.17;
    let ahead = 18.0 * sin(wf * t + p);
    let aside = 22.0 * sin(wr * t + p * 1.3);
    let up = 12.0 * sin(wu * t + p * 0.7);
    // Its velocity across the swarm turns it, its climb pitches it, and its sideways
    // acceleration banks it.
    let drift = 22.0 * wr * cos(wr * t + p * 1.3);
    let climb = 12.0 * wu * cos(wu * t + p * 0.7);
    let swerve = -22.0 * wr * wr * sin(wr * t + p * 1.3);

    let along = destination(lead.lat, lead.lon, heading, back + ahead);
    let at = destination(along.lat, along.lon, heading + 90.0, right + aside);
    pose(
        position(at.lat, at.lon, s.alt + up),
        ((heading + atan(drift / s.speed).to_degrees()) % 360.0 + 360.0) % 360.0,
        atan(climb / s.speed).to_degrees(),
        bank + atan(swerve / 9.81).to_degrees()
    )
}
