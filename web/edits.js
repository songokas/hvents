// Turns what was typed in the editor into the request that saves it

import { addEvent, blockName, getEvent, removeEvent, replaceEvent } from "./blocks.js";

const rootOf = (file) => (file.id === 0 ? "events" : null);
const fullName = (file, name) => (file.prefix ? `${file.prefix}_${name}` : name);

export function findFile(config, path) {
  const file = config.files.find((f) => f.path === path);
  if (!file) {
    throw new Error(`${path} is no longer part of the configuration`);
  }
  return file;
}

/** What the editor shows for an event card */
export function openEvent(config, event) {
  const file = config.files.find((f) => f.id === event.file);
  return {
    path: file.path,
    key: event.key,
    block: getEvent(file.text, rootOf(file), event.key),
    start: config.start_with.names.includes(event.name),
  };
}

/** `start_with` after the event `old` became `name`, either may be missing */
function startNames(names, old, name, start) {
  const wanted = start && name;
  const at = names.indexOf(old);
  const next = names.filter((n) => n !== old && n !== name);
  if (wanted) {
    next.splice(at === -1 ? next.length : at, 0, name);
  }
  const same = next.length === names.length && next.every((n, i) => n === names[i]);
  return same ? null : next;
}

/**
 * `key` is null for a new event, `whole` sends `block` as the content of the
 * file
 */
export function draft(config, { path, key, block, start, remove, whole }) {
  const file = findFile(config, path);
  const request = { file: file.id, text: block, version: file.version };
  if (whole) {
    return request;
  }

  const root = rootOf(file);
  const old = key ? fullName(file, key) : undefined;
  let name;
  if (remove) {
    request.text = removeEvent(file.text, root, key);
  } else {
    name = fullName(file, blockName(block));
    const taken = name !== old && config.events.find((event) => event.name === name);
    if (taken) {
      throw new Error(`event ${name} already exists`);
    }
    request.text = key ? replaceEvent(file.text, root, key, block) : addEvent(file.text, root, block);
  }

  const names = startNames(config.start_with.names, old, name, start);
  if (names) {
    request.start_with = { names, version: config.start_with.version };
  }
  return request;
}
