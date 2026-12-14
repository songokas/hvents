import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";

import { addEvent, getEvent, listEvents, removeEvent, replaceEvent } from "./blocks.js";

const keys = (text, root) => listEvents(text, root).map((event) => event.key);

const FILE = `# yaml-language-server: $schema=x

# first
a:
  forward:
  next_event: b

# about b
# more about b
b: {forward: }
`;

test("getting and replacing every example event changes nothing", () => {
  const directory = new URL("../examples/", import.meta.url);
  let seen = 0;
  for (const name of readdirSync(directory).filter((n) => n.endsWith(".yaml") && n !== "scheme.yaml")) {
    const text = readFileSync(new URL(name, directory), "utf8");
    const root = /^events:/m.test(text) ? "events" : null;
    for (const { key } of listEvents(text, root)) {
      assert.equal(replaceEvent(text, root, key, getEvent(text, root, key)), text, `${name} ${key}`);
      seen += 1;
    }
  }
  assert.ok(seen > 30, `${seen}`);
});

test("a block has the comments above it and starts at column 0", () => {
  const main = "events:\n  # first\n  a:\n    forward:\n\n  b:\n    forward:\nmqtt: {}\n";
  assert.equal(getEvent(main, "events", "a"), "# first\na:\n  forward:\n");
  assert.equal(getEvent(main, "events", "b"), "b:\n  forward:\n");
});

test("replace keeps the other events and their comments", () => {
  const replaced = replaceEvent(FILE, null, "a", "a:\n  print: stdout\n");
  assert.equal(replaced, FILE.replace("# first\na:\n  forward:\n  next_event: b\n", "a:\n  print: stdout\n"));
});

test("a block is indented like the section it goes into", () => {
  const main = "events:\n  a: {forward: }\nhttp: {}\n";
  assert.equal(
    replaceEvent(main, "events", "a", "a:\n  forward:\n"),
    "events:\n  a:\n    forward:\n  \nhttp: {}\n".replace("  \n", ""),
  );
});

test("remove takes the event and its comments only", () => {
  assert.equal(removeEvent(FILE, null, "a"), "# yaml-language-server: $schema=x\n\n# about b\n# more about b\nb: {forward: }\n");
  assert.equal(removeEvent(FILE, null, "b"), "# yaml-language-server: $schema=x\n\n# first\na:\n  forward:\n  next_event: b\n");
});

test("removing the last event of the main file leaves the section", () => {
  assert.equal(removeEvent("events:\n  a: {forward: }\n", "events", "a"), "events:\n");
});

test("add goes after the last event", () => {
  assert.equal(
    addEvent("events:\n  a: {forward: }\n\n  # end\n", "events", "c:\n  forward:\n"),
    "events:\n  a: {forward: }\n\n  c:\n    forward:\n\n  # end\n",
  );
  for (const [text, root, expected] of [
    ["", "events", "events:\n  c: {forward: }\n"],
    ["events: {}\n", "events", "events:\n  c: {forward: }\n"],
    ["events:\n", "events", "events:\n  c: {forward: }\n"],
    ["", null, "c: {forward: }\n"],
    ["{}\n", null, "c: {forward: }\n"],
    ["# note\n", null, "# note\nc: {forward: }\n"],
  ]) {
    assert.equal(addEvent(text, root, "c: {forward: }\n"), expected, JSON.stringify(text));
  }
});

test("line endings of the file are kept", () => {
  const crlf = FILE.replaceAll("\n", "\r\n");
  const replaced = replaceEvent(crlf, null, "a", "a:\n  print: stdout\n");
  assert.ok(replaced.includes("a:\r\n  print: stdout\r\n"));
  assert.ok(!replaced.replaceAll("\r\n", "").includes("\n"));
});

test("a block has to be exactly one event", () => {
  for (const block of ["a: 1\nb: 2\n", "", "- a\n", "just text", "a: [\n", "  a:\n    forward:\n", "{a: {forward: }}\n"]) {
    assert.throws(() => replaceEvent(FILE, null, "a", block), Error, JSON.stringify(block));
  }
});

test("adding an existing name is refused", () => {
  assert.throws(() => addEvent(FILE, null, "a: {forward: }\n"), /already/);
});

test("events written on one line can not be cut apart", () => {
  assert.throws(() => listEvents("events: {a: {forward: }, b: {forward: }}\n", "events"), /one line/);
});

test("a comment further left does not cut an event in two", () => {
  const file = "z:\n  forward:\na:\n  print: stdout\n# disabled\n#  next_event: b\n  data: x\nb:\n  forward:\n";
  assert.match(getEvent(file, null, "a"), /data: x/);
  assert.equal(removeEvent(file, null, "a"), "z:\n  forward:\nb:\n  forward:\n");

  for (const comment of ["# off", "  # off"]) {
    const main = `events:\n  a:\n    print: stdout\n${comment}\n    data: x\n  b:\n    forward:\n`;
    assert.match(getEvent(main, "events", "a"), /data: x/);
    assert.equal(removeEvent(main, "events", "a"), "events:\n  b:\n    forward:\n");
  }
});
