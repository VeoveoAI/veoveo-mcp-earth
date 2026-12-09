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
  if (recording) {
    const response = await fetch(`/simulation/recordings/${recording}`, { cache: "no-store" });
    if (!response.ok) throw new Error("This geographic recording could not be opened.");
    window.earthSimulationData = await response.text();
    window.earthSimulationMode = "replay";
    controls.hidden = false;
    const seek = document.getElementById("simulation-seek");
    seek.addEventListener("input", () => { window.earthSimulationCommand = `seek:${seek.value}`; });
    document.getElementById("simulation-play").addEventListener("click", () => {
      window.earthSimulationCommand = "play";
    });
    document.getElementById("simulation-delivery").addEventListener("click", () => {
      window.earthSimulationCommand = "delivery";
    });
    return;
  }
  await new Promise((resolve, reject) => {
    const stream = new EventSource(`/simulation/runs/${run}`);
    let started = false;
    const unavailable = (message) => {
      stream.close();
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
        clearTimeout(timer);
        if (!started) {
          unavailable("The simulation has stopped. Open its retained recording to replay.");
          return;
        }
      }
      if (!started && !data.geographicAnchor) return;
      window.earthSimulationMode = "live";
      window.earthSimulationData = event.data;
      if (!started) {
        started = true;
        clearTimeout(timer);
        resolve();
      }
    };
    window.addEventListener("pagehide", () => stream.close(), { once: true });
  });
}
