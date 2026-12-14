// Cuts single events out of the YAML text and puts them back. The text is only
// ever spliced, never written out from a parsed document, so everything outside
// the edited event stays exactly as it was.

import { isMap, parseDocument } from "yaml";

const BOM = "﻿";

function split(text) {
  const bom = text.startsWith(BOM) ? BOM : "";
  const body = text.slice(bom.length);
  return {
    bom,
    lines: body === "" ? [] : body.split(/(?<=\n)/),
    eol: body.includes("\r\n") ? "\r\n" : "\n",
  };
}

const bare = (line) => line.replace(/\r?\n$/, "");
const isBlank = (line) => bare(line).trim() === "";
const indentOf = (line) => line.length - line.trimStart().length;
const isComment = (line) => line.trimStart().startsWith("#");

function parse(text) {
  const document = parseDocument(text);
  if (document.errors.length) {
    throw new Error(document.errors[0].message);
  }
  return document;
}

/** The mapping of events, `root` is the key it is written under, if any */
function eventMap(body, root) {
  const document = parse(body);
  const node = root ? document.get(root, true) : document.contents;
  if (node === undefined || node === null || (!node.items && node.value === null)) {
    return [];
  }
  if (!isMap(node)) {
    throw new Error("events have to be written as `name:` entries");
  }
  if (node.flow && node.items.length) {
    throw new Error("events written on one line can only be edited as a whole file");
  }
  return node.items;
}

/** Events with the lines they take, comments directly above included */
function blocks(text, root) {
  const { lines } = split(text);
  const starts = [0];
  lines.forEach((line) => starts.push(starts.at(-1) + line.length));

  return eventMap(lines.join(""), root).map((pair) => {
    let first = starts.findLastIndex((start) => start <= pair.key.range[0]);
    const indent = indentOf(lines[first]);
    let end = first + 1;
    for (let i = first + 1; i < lines.length; i++) {
      const deeper = indentOf(lines[i]) > indent;
      // a comment may be further left than the event it is in
      if (isBlank(lines[i]) || (!deeper && isComment(lines[i]))) {
        continue;
      }
      const closing = indentOf(lines[i]) === indent && /^\s*[}\]]/.test(lines[i]);
      if (!deeper && !closing) {
        break;
      }
      end = i + 1;
    }
    while (
      first > 0 &&
      isComment(lines[first - 1]) &&
      indentOf(lines[first - 1]) === indent &&
      !lines[first - 1].includes("yaml-language-server")
    ) {
      first -= 1;
    }
    return { key: String(pair.key.value), first, end, indent };
  });
}

function find(text, root, key) {
  const block = blocks(text, root).find((b) => b.key === key);
  if (!block) {
    throw new Error(`event ${key} is not in this file`);
  }
  return block;
}

/** Character positions of every event */
export function listEvents(text, root) {
  const { bom, lines } = split(text);
  const offset = (line) => lines.slice(0, line).join("").length + bom.length;
  return blocks(text, root).map(({ key, first, end }) => ({
    key,
    start: offset(first),
    end: offset(end),
  }));
}

export function getEvent(text, root, key) {
  const { first, end, indent } = find(text, root, key);
  const prefix = " ".repeat(indent);
  return split(text)
    .lines.slice(first, end)
    .map((line) => bare(line))
    .map((line) => (line.startsWith(prefix) ? line.slice(indent) : line))
    .join("\n")
    .concat("\n");
}

/** The name of a block, which has to be exactly one `name:` entry */
export function blockName(block) {
  const document = parse(block);
  const map = document.contents;
  const single = isMap(map) && !map.flow && map.items.length === 1;
  const atColumnZero = single && /(^|\n)$/.test(block.slice(0, map.items[0].key.range[0]));
  if (!atColumnZero) {
    throw new Error("write exactly one event, starting with `name:` at the start of a line");
  }
  return String(map.items[0].key.value);
}

function indented(block, indent, eol) {
  const prefix = " ".repeat(indent);
  return block
    .replace(/\s*$/, "")
    .split(/\r?\n/)
    .map((line) => (line === "" ? "" : prefix + line))
    .join(eol)
    .concat(eol);
}

export function replaceEvent(text, root, key, block) {
  const name = blockName(block);
  if (name !== key && blocks(text, root).some((b) => b.key === name)) {
    throw new Error(`event ${name} already exists`);
  }
  const { first, end, indent } = find(text, root, key);
  const { bom, lines, eol } = split(text);
  let replacement = indented(block, indent, eol);
  if (!lines[end - 1].endsWith("\n")) {
    replacement = replacement.slice(0, -eol.length);
  }
  return bom + [...lines.slice(0, first), replacement, ...lines.slice(end)].join("");
}

export function removeEvent(text, root, key) {
  let { first, end } = find(text, root, key);
  const { bom, lines } = split(text);
  // do not leave two blank lines, or one at the end
  if (first > 0 && isBlank(lines[first - 1])) {
    if (end === lines.length) {
      first -= 1;
    } else if (isBlank(lines[end])) {
      end += 1;
    }
  }
  return bom + [...lines.slice(0, first), ...lines.slice(end)].join("");
}

export function addEvent(text, root, block) {
  const name = blockName(block);
  const existing = blocks(text, root);
  if (existing.some((b) => b.key === name)) {
    throw new Error(`event ${name} already exists`);
  }
  const { bom, lines, eol } = split(text);
  if (lines.length && !lines.at(-1).endsWith("\n")) {
    lines[lines.length - 1] += eol;
  }

  const last = existing.at(-1);
  if (last) {
    lines.splice(last.end, 0, eol + indented(block, last.indent, eol));
  } else if (root) {
    const header = new RegExp(`^${root}:[ \\t]*(\\{\\s*\\})?[ \\t]*(#.*)?$`);
    const at = lines.findIndex((line) => header.test(bare(line)));
    if (at === -1) {
      lines.push(`${root}:${eol}`, indented(block, 2, eol));
    } else {
      lines[at] = lines[at].replace(/[ \t]*\{\s*\}/, "");
      lines.splice(at + 1, 0, indented(block, 2, eol));
    }
  } else {
    const empty = lines.findIndex((line) => /^\{\s*\}$/.test(bare(line)));
    if (empty === -1) {
      lines.push(indented(block, 0, eol));
    } else {
      lines.splice(empty, 1, indented(block, 0, eol));
    }
  }
  return bom + lines.join("");
}
