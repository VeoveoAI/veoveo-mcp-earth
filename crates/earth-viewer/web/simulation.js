// Private simulation input for the Earth host. Browser requests stay on the app origin.
export async function prepareSimulation() {
  const params = new URLSearchParams(location.search);
  const recording = params.get("recording");
  const run = params.get("run");
  if (!recording && !run) return;

  const panel = document.getElementById("simulation");
  const status = document.getElementById("simulation-status");
  const controls = document.getElementById("simulation-controls");
  const uuid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
  panel.hidden = false;
  const capture = () => {
    window.earthSimulationCapturing = panel.matches(":hover") || panel.contains(document.activeElement);
  };
  for (const event of ["pointerenter", "pointerleave", "focusin", "focusout"]) {
    panel.addEventListener(event, () => queueMicrotask(capture));
  }

  if (Boolean(recording) === Boolean(run) || !uuid.test(recording ?? run)) {
    status.textContent = "Choose one simulation run or recording.";
    return;
  }
  status.textContent = recording ? "Loading recording…" : "Waiting for the simulation…";
  const seek = document.getElementById("simulation-seek");
  const play = document.getElementById("simulation-play");
  const delivery = document.getElementById("simulation-delivery");
  seek.addEventListener("input", () => { window.earthSimulationCommand = `seek:${seek.value}`; });
  play.addEventListener("click", () => { window.earthSimulationCommand = "play"; });
  if (recording) {
    const response = await fetch(`/simulation/recordings/${recording}`, { cache: "no-store" });
    if (!response.ok) throw new Error("This geographic recording could not be opened.");
    window.earthSimulationData = await response.text();
    window.earthSimulationMode = "replay";
    controls.hidden = false;
    delivery.addEventListener("click", () => {
      window.earthSimulationCommand = "delivery";
    });
    return;
  }
  play.textContent = "Hold";
  delivery.hidden = true;
  const control = rerouteControl(run);
  await new Promise((resolve, reject) => {
    const stream = new EventSource(`/simulation/runs/${run}`);
    let started = false;
    const unavailable = (message) => {
      stream.close();
      control.stop();
      clearTimeout(timer);
      window.earthSimulationUnavailable = true;
      status.textContent = message;
      if (!started) reject(new Error(message));
    };
    const timer = setTimeout(() => unavailable("The simulation has no geographic observation yet."), 90000);
    stream.addEventListener("unavailable", () => unavailable("Simulation observations are unavailable."));
    stream.onmessage = (event) => {
      const data = JSON.parse(event.data);
      if (data.state === "stopped") {
        stream.close();
        control.stop();
        clearTimeout(timer);
        if (!started) {
          unavailable("The simulation has stopped. Open its retained recording to replay.");
          return;
        }
      }
      if (!started && !data.geographicAnchor) return;
      if (data.state === "advancing") control.observe(data.vehicles);
      window.earthSimulationMode = "live";
      window.earthSimulationData = event.data;
      if (!started) {
        started = true;
        controls.hidden = false;
        clearTimeout(timer);
        resolve();
      }
    };
    window.addEventListener("pagehide", () => stream.close(), { once: true });
  });
}

function rerouteControl(run) {
  const form = document.getElementById("simulation-reroute");
  const status = document.getElementById("simulation-control-status");
  const select = form.elements.namedItem("entity");
  const button = form.querySelector("button");
  let pending;
  let shape;
  let busy = false;
  let stopped = false;
  const update = () => { button.disabled = stopped || busy || !select.value; };
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (stopped || busy || !form.reportValidity()) return;
    const values = new FormData(form);
    const args = { run, entity: values.get("entity"), destinationXzM: [Number(values.get("x")), Number(values.get("z"))] };
    const key = JSON.stringify(args);
    if (pending?.key !== key) pending = { key, request: { ...args, commandId: crypto.randomUUID() } };
    busy = true;
    update();
    status.hidden = false;
    status.textContent = "Waiting for the solver…";
    try {
      const response = await fetch(`/simulation/runs/${run}`, {
        method: "POST", cache: "no-store", headers: { "content-type": "application/json" }, body: JSON.stringify(pending.request),
      });
      if (!response.ok) throw new Error(response.status === 403 ? "Rerouting requires control access to this run." : await response.text());
      const receipt = await response.json();
      if (receipt.commandId !== pending.request.commandId) throw new Error("No matching solver confirmation arrived. Try again.");
      status.textContent = `Rerouted ${receipt.entity} at tick ${receipt.effectiveTick}.`;
      pending = undefined;
    } catch (error) {
      status.textContent = error.message || "No reroute confirmation arrived. Try again.";
    } finally {
      busy = false;
      update();
    }
  });
  return {
    observe(vehicles) {
      const open = vehicles.filter((vehicle) => vehicle.deliveredTick == null).map((vehicle) => vehicle.entity);
      const next = JSON.stringify(open);
      if (shape === next) return;
      shape = next;
      const previous = select.value;
      select.replaceChildren(...open.map((entity) => new Option(entity, entity)));
      if (open.includes(previous)) select.value = previous;
      form.hidden = open.length === 0;
      update();
    },
    stop() { stopped = true; form.hidden = true; update(); },
  };
}
