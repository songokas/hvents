// Draws events as cards and the links between them. Configuration text only
// ever reaches the document as text, the page holds the access token.

import dagre from "@dagrejs/dagre";

const SVG = "http://www.w3.org/2000/svg";
const MARGIN = 20;
const LABEL_LENGTH = 40;

export function element(tag, { className, text, ...attributes } = {}, children = []) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  Object.entries(attributes).forEach(([name, value]) => node.setAttribute(name, value));
  node.append(...children);
  return node;
}

function svg(tag, attributes, text) {
  const node = document.createElementNS(SVG, tag);
  Object.entries(attributes).forEach(([name, value]) => node.setAttribute(name, value));
  if (text !== undefined) node.textContent = text;
  return node;
}

function card({ title, kind, marks, className = "" }, open) {
  const node = element("button", { className: `card ${className}`, type: "button" }, [
    element("strong", { text: title }),
    element("span", { className: "kind", text: kind }),
    element("span", { className: "marks" }, marks.map((mark) => element("span", { className: "mark", text: mark }))),
  ]);
  node.addEventListener("click", open);
  return node;
}

/** `cards`: {id, title, kind, marks, className, open}, `links`: {from, to, label} */
export function draw(canvas, cards, links) {
  canvas.replaceChildren();
  const graph = new dagre.graphlib.Graph({ multigraph: true });
  graph.setGraph({ rankdir: "LR", nodesep: 24, ranksep: 90, marginx: MARGIN, marginy: MARGIN });
  graph.setDefaultEdgeLabel(() => ({}));

  const nodes = new Map();
  for (const described of cards) {
    const node = card(described, described.open);
    canvas.append(node);
    nodes.set(described.id, node);
    graph.setNode(described.id, { width: node.offsetWidth, height: node.offsetHeight });
  }

  links
    .filter((link) => nodes.has(link.from) && nodes.has(link.to))
    .forEach(({ from, to, label }, index) => {
      const short = label.length > LABEL_LENGTH ? `${label.slice(0, LABEL_LENGTH)}…` : label;
      const size = label ? { width: short.length * 6, height: 14, labelpos: "c" } : {};
      graph.setEdge(from, to, { short, label, ...size }, String(index));
    });
  dagre.layout(graph);

  for (const [id, node] of nodes) {
    const { x, y, width, height } = graph.node(id);
    node.style.left = `${x - width / 2}px`;
    node.style.top = `${y - height / 2}px`;
  }

  const { width = 0, height = 0 } = graph.graph();
  canvas.style.width = `${width}px`;
  canvas.style.height = `${height}px`;

  const arrow = svg("marker", {
    id: "arrow", viewBox: "0 0 10 10", refX: 9, refY: 5,
    markerWidth: 7, markerHeight: 7, orient: "auto",
  });
  arrow.append(svg("path", { d: "M0,0 L10,5 L0,10 z" }));
  const drawing = svg("svg", { width, height });
  drawing.append(arrow);

  for (const edge of graph.edges()) {
    const { points, x, y, short, label } = graph.edge(edge);
    const path = points.map((p, i) => `${i ? "L" : "M"}${p.x},${p.y}`).join(" ");
    drawing.append(svg("path", { class: "link", d: path, "marker-end": "url(#arrow)" }));
    if (label) {
      const text = svg("text", { x, y }, short);
      text.append(svg("title", {}, label));
      drawing.append(text);
    }
  }
  canvas.prepend(drawing);
}
