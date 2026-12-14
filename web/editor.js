// The popup with the YAML of one event, or of a whole file that has no cards

import { request } from "./api.js";
import { element } from "./diagram.js";
import { draft, findFile, openEvent } from "./edits.js";

const byId = (id) => document.getElementById(id);
const dialog = byId("editor");
const yaml = byId("yaml");
const start = byId("start");
const answer = byId("answer");
const fileChoice = byId("file");
const nameInput = byId("name");
const buttons = ["check", "save", "force", "reload", "delete", "close"].map(byId);

/** Given by the page: `config()` returns it, `replace(config)` draws it again */
let page;
/** What is being edited: {path, key, block, start, whole, readOnly, adding} */
let target;
let initial;

const template = (name) => `${name}:\n  forward:\n`;
const current = () => JSON.stringify([yaml.value, start.checked]);
const isDirty = () => dialog.open && current() !== initial;

function say(messages) {
  answer.replaceChildren(
    ...messages.map(({ severity = "error", message }) => element("li", { className: severity, text: message })),
  );
}

const info = (message) => say([{ severity: "info", message }]);

function show(edited, title, where) {
  target = edited;
  byId("title").textContent = title;
  byId("where").textContent = where;
  yaml.value = edited.block;
  yaml.readOnly = edited.readOnly;
  start.checked = edited.start;
  start.disabled = edited.readOnly;
  byId("start-row").hidden = edited.whole;
  byId("adding").hidden = !edited.adding;
  byId("check").hidden = edited.readOnly;
  byId("save").hidden = edited.readOnly;
  byId("delete").hidden = edited.readOnly || edited.whole || edited.adding;
  byId("force").hidden = true;
  byId("reload").hidden = true;
  say([]);
  initial = current();
  dialog.showModal();
  yaml.focus();
  yaml.setSelectionRange(0, 0);
}

export function openFile(file, message) {
  show(
    { path: file.path, block: file.text, start: false, whole: true, readOnly: file.read_only },
    "Whole file",
    file.path,
  );
  if (message) {
    info(message);
  }
}

export function open(event) {
  const config = page.config();
  const file = config.files.find((f) => f.id === event.file);
  if (event.read_only) {
    const edited = { path: file.path, block: "# written as a .feature file, edit the file itself\n", start: false, readOnly: true };
    show(edited, event.name, file.path);
    return;
  }
  try {
    const edited = openEvent(config, event);
    show(edited, event.name, `${file.path} (${event.kind})`);
  } catch (error) {
    openFile(file, `${event.name} can not be edited on its own: ${error.message}`);
  }
}

function openNew() {
  const writable = page.config().files.filter((file) => !file.read_only && file.parsed);
  fileChoice.replaceChildren(...writable.map((file) => element("option", { value: file.path, text: file.path })));
  nameInput.value = "new_event";
  const edited = { path: fileChoice.value, key: null, block: template("new_event"), start: false, adding: true };
  show(edited, "Add event", "");
}

/** A request body from what is on screen, or null after saying why not */
function prepare(changes) {
  try {
    return draft(page.config(), { ...target, block: yaml.value, start: start.checked, ...changes });
  } catch (error) {
    say([{ message: error.message }]);
    return null;
  }
}

async function send(path, body) {
  buttons.forEach((button) => (button.disabled = true));
  byId("force").hidden = true;
  try {
    return await request("POST", path, body);
  } catch (error) {
    say([{ message: `hvents does not answer: ${error.message}` }]);
    return {};
  } finally {
    buttons.forEach((button) => (button.disabled = false));
  }
}

function failed(status, result) {
  if (status === 409) {
    byId("reload").hidden = false;
    say([{ message: "The file was changed on disk. Reload to get the new content, your text is kept." }]);
  } else if (result?.problems) {
    say(result.problems);
    byId("force").hidden = !result.already_broken;
  } else if (status) {
    say([{ message: result.error ?? `Request failed (${status})` }]);
  }
}

async function check() {
  const body = prepare();
  if (!body) return;
  const { status, answer: result } = await send("/api/check", body);
  if (status !== 200) {
    failed(status, result);
  } else if (result.problems.length) {
    say(result.problems);
  } else {
    info("No problems found");
  }
}

async function save(changes, force = false) {
  const body = prepare(changes);
  if (!body) return;
  const { status, answer: result } = await send("/api/save", { ...body, force });
  if (status !== 200) {
    failed(status, result);
    return;
  }
  dialog.close();
  page.replace(result);
}

async function reload() {
  try {
    const { status, answer: config } = await request("GET", "/api/config");
    if (status !== 200) {
      failed(status, config);
      return;
    }
    page.replace(config);
    findFile(config, target.path);
    byId("reload").hidden = true;
    info(target.whole ? "Reloaded. Saving replaces the whole file with this text." : "Reloaded. Saving replaces this event with this text.");
  } catch (error) {
    say([{ message: error.message }]);
  }
}

function close() {
  if (!isDirty() || confirm("Discard the unsaved changes?")) {
    dialog.close();
  }
}

export function setup(callbacks) {
  page = callbacks;
  byId("add").addEventListener("click", openNew);
  byId("check").addEventListener("click", check);
  byId("save").addEventListener("click", () => save());
  byId("force").addEventListener("click", () => save({}, true));
  byId("delete").addEventListener("click", () => {
    if (confirm(`Delete ${byId("title").textContent}?`)) {
      save({ remove: true });
    }
  });
  byId("reload").addEventListener("click", reload);
  byId("close").addEventListener("click", close);
  // a text that changed has to be checked again before it is forced
  yaml.addEventListener("input", () => (byId("force").hidden = true));

  fileChoice.addEventListener("change", () => (target.path = fileChoice.value));
  nameInput.addEventListener("input", () => {
    // follows the name until the template itself is changed
    if (/^[^\n]*:\n {2}forward:\n$/.test(yaml.value)) {
      yaml.value = template(nameInput.value);
    }
  });

  dialog.addEventListener("cancel", (event) => {
    event.preventDefault();
    close();
  });
  dialog.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      close();
    }
  });
  addEventListener("beforeunload", (event) => {
    if (isDirty()) {
      event.preventDefault();
    }
  });
}
