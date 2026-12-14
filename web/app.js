import { request, takeToken } from "./api.js";
import { draw, element } from "./diagram.js";
import { open, openFile, setup } from "./editor.js";

const status = document.getElementById("status");
const problems = document.getElementById("problems");
const canvas = document.getElementById("canvas");

let config;

function cards() {
  const started = new Set(config.start_with.names);
  const events = config.events.map((event) => ({
    id: event.name,
    title: event.name,
    kind: event.kind,
    marks: [
      started.has(event.name) && "start",
      event.dynamic && "next: decided at run time",
      event.read_only && "read only",
    ].filter(Boolean),
    open: () => open(event),
  }));
  const unparsed = config.files
    .filter((file) => !file.parsed)
    .map((file) => ({
      id: `file:${file.id}`,
      title: file.path,
      kind: "can not be read",
      marks: [],
      className: "unparsed",
      open: () => openFile(file),
    }));
  return [...unparsed, ...events];
}

export function showProblems(list, found) {
  list.replaceChildren(
    ...found.map(({ severity, message }) => element("li", { className: severity, text: message })),
  );
}

function render() {
  showProblems(problems, config.problems);
  draw(canvas, cards(), config.links);
  status.textContent = `${config.events.length} events. No events are running in setup mode.`;
  document.getElementById("add").hidden = false;
}

setup({
  config: () => config,
  replace: (changed) => {
    config = changed;
    render();
  },
});

async function load() {
  const { status: code, answer } = await request("GET", "/api/config");
  if (code !== 200) {
    status.textContent = answer.error ?? `The configuration could not be loaded (${code})`;
    return;
  }
  config = answer;
  render();
}

function start() {
  takeToken();
  load().catch((error) => {
    status.textContent = `hvents does not answer: ${error.message}`;
  });
}

// pasting a new link into the same tab only changes the fragment
addEventListener("hashchange", start);
start();
