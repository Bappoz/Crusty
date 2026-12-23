import { EXAMPLES } from "./examples.js";

const TEXT = {
  pt: {
    lead: "Escreva C. Um compilador feito em Rust traduz, otimiza e executa seu programa aqui na página, e mostra cada etapa.",
    language: "English", docs: "Documentação", source: "Código no GitHub",
    example: "Exemplo", run: "Executar", code: "Código em C",
    levels: "Instruções executadas em cada nível de otimização",
    tabs: { output: "Saída", ir: "Código intermediário", asm: "Assembly x86-64" },
    running: "Compilando…", empty: "(o programa não imprimiu nada)",
    line: (n) => `linha ${n}`, stage: { lexico: "Erro ao ler o texto", sintatico: "Erro de sintaxe", semantico: "Erro de significado", traducao: "Ainda não suportado" },
    warning: "Aviso",
    done: (r) => `Terminou com código ${r.code}.`, saved: (p) => ` Neste nível, ${p}% menos instruções que em O0.`,
    fault: (m) => `Parou durante a execução: ${m}.`, failed: (n) => (n === 1 ? "1 erro encontrado." : `${n} erros encontrados.`),
    slow: "O programa demorou demais e foi interrompido.",
    broken: "Este navegador não conseguiu carregar o módulo WebAssembly.",
  },
  en: {
    lead: "Write C. A compiler written in Rust translates, optimizes and runs your program right on this page, and shows every step.",
    language: "Português", docs: "Documentation", source: "Code on GitHub",
    example: "Example", run: "Run", code: "C code",
    levels: "Instructions executed at each optimization level",
    tabs: { output: "Output", ir: "Intermediate code", asm: "x86-64 assembly" },
    running: "Compiling…", empty: "(the program printed nothing)",
    line: (n) => `line ${n}`, stage: { lexico: "Lexical error", sintatico: "Syntax error", semantico: "Semantic error", traducao: "Not supported yet" },
    warning: "Warning",
    done: (r) => `Finished with code ${r.code}.`, saved: (p) => ` At this level, ${p}% fewer instructions than at O0.`,
    fault: (m) => `Stopped while running: ${m}.`, failed: (n) => (n === 1 ? "1 error found." : `${n} errors found.`),
    slow: "The program took too long and was stopped.",
    broken: "This browser could not load the WebAssembly module.",
  },
};

const $ = (selector) => document.querySelector(selector);
const element = (tag, properties = {}, ...children) => {
  const node = Object.assign(document.createElement(tag), properties);
  node.append(...children);
  return node;
};

const query = new URLSearchParams(location.search);
let language = query.get("lang") ?? (navigator.language.startsWith("pt") ? "pt" : "en");
if (!TEXT[language]) language = "en";
const t = () => TEXT[language];

const TIMEOUT = 15000;
let worker = null, timer = 0, typing = 0, request = 0;
let results = [], level = 3, tab = "output", notice = null;

function start() {
  worker?.terminate();
  worker = new Worker("worker.js");
  worker.onmessage = ({ data }) => {
    if (data.id !== request) return;
    if (data.failure) return finish(() => t().broken);
    if (data.level === 0) results = [];
    results[data.level] = data.result;
    if (data.level === 3 || data.result.errors) finish(null);
    draw();
  };
  worker.onerror = () => finish(() => t().broken);
}

function finish(message) {
  clearTimeout(timer);
  notice = message;
  drawStatus();
}

function run() {
  clearTimeout(typing);
  clearTimeout(timer);
  request++;
  notice = () => t().running;
  drawStatus();
  worker.postMessage({ id: request, source: $("#code").value });
  timer = setTimeout(() => {
    start();
    finish(() => t().slow);
  }, TIMEOUT);
}

const current = () => results[level] ?? results[0];

function draw() {
  const result = current();
  if (!result) return;
  const problems = [
    ...(result.errors ?? []).map((item) => ({ ...item, kind: t().stage[result.stage] ?? result.stage })),
    ...(tab === "output" ? (result.warnings ?? []) : []).map((item) => ({ ...item, kind: t().warning, warning: true })),
  ];
  $("#problems").hidden = problems.length === 0;
  $("#problems").replaceChildren(
    ...problems.map((problem) => {
      const where = problem.line ? `, ${t().line(problem.line)}` : "";
      const button = element("button", { type: "button" }, element("b", { textContent: `${problem.kind}${where}: ` }), problem.message);
      button.onclick = () => problem.line && goTo(problem.line, problem.column);
      return element("li", { className: problem.warning ? "warning" : "" }, button);
    }),
  );
  drawListing(result);
  drawGutter(new Set((result.errors ?? []).map((item) => item.line)));

  const most = results[0]?.steps ?? 0;
  document.querySelectorAll("#levels button").forEach((button, index) => {
    const steps = results[index]?.steps;
    button.ariaPressed = String(index === level);
    button.style.setProperty("--share", steps && most ? Math.max(steps / most, 0.01) : 0);
    button.querySelector("small").textContent = steps === undefined ? "" : steps.toLocaleString(language);
  });
  document.querySelectorAll("#tabs button").forEach((button) => {
    const active = button.dataset.tab === tab;
    button.ariaSelected = String(active);
    button.tabIndex = active ? 0 : -1;
    if (active) $("#paper").setAttribute("aria-labelledby", button.id);
  });
  drawStatus();
}

function drawListing(result) {
  const listing = $("#listing");
  if (result.errors) return listing.replaceChildren();
  if (tab === "output") {
    return listing.replaceChildren(result.output || element("span", { className: "note", textContent: t().empty }));
  }
  listing.replaceChildren(
    ...result[tab].split("\n").map((line) => {
      const heading = /^\s*[\w.@]+:$|^fn /.test(line);
      return element("span", { className: heading ? "label" : "", textContent: `${line}\n` });
    }),
  );
}

function drawStatus() {
  const result = current();
  let message = "";
  if (notice) message = notice();
  else if (result?.errors) message = t().failed(result.errors.length);
  else if (result) {
    message = result.fault ? t().fault(result.fault) : t().done(result);
    const saved = Math.round((1 - result.steps / results[0].steps) * 100);
    if (!result.fault && level > 0 && saved > 0) message += t().saved(saved);
  }
  $("#status").textContent = message;
}

function drawGutter(bad = new Set()) {
  const count = $("#code").value.split("\n").length;
  $("#gutter").replaceChildren(
    ...Array.from({ length: count }, (_, index) =>
      element("div", { className: bad.has(index + 1) ? "bad" : "", textContent: index + 1 }),
    ),
  );
  $("#gutter").scrollTop = $("#code").scrollTop;
}

function goTo(line, column) {
  const code = $("#code");
  const before = code.value.split("\n").slice(0, line - 1).join("\n").length + (line > 1 ? 1 : 0);
  const at = before + Math.max(column - 1, 0);
  code.focus();
  code.setSelectionRange(at, at);
  code.scrollTop = Math.max(line * 24 - code.clientHeight / 2, 0);
}

function label() {
  document.documentElement.lang = language === "pt" ? "pt-BR" : "en";
  $("#lead").textContent = t().lead;
  $("#language").textContent = t().language;
  $("#language").lang = language === "pt" ? "en" : "pt-BR";
  $("#docs").textContent = t().docs;
  $("#source-link").textContent = t().source;
  $("label").textContent = t().example;
  $("#run").textContent = t().run;
  $("#code").ariaLabel = t().code;
  $("legend").textContent = t().levels;
  document.querySelectorAll("#tabs button").forEach((button) => (button.textContent = t().tabs[button.dataset.tab]));
  document.querySelectorAll("#example option").forEach((option, index) => (option.textContent = EXAMPLES[index].name[language]));
  drawStatus();
  draw();
}

function load(id) {
  const example = EXAMPLES.find((item) => item.id === id) ?? EXAMPLES[0];
  $("#example").value = example.id;
  $("#code").value = example.source;
  $("#code").scrollTop = 0;
  drawGutter();
  run();
}

$("#example").append(...EXAMPLES.map(({ id }) => element("option", { value: id })));
$("#levels").append(
  ...[0, 1, 2, 3].map((index) => {
    const button = element("button", { type: "button" }, `O${index}`, element("small"));
    button.onclick = () => {
      level = index;
      draw();
    };
    return button;
  }),
);
$("#tabs").append(
  ...["output", "ir", "asm"].map((name) => {
    const button = element("button", { type: "button", role: "tab", id: `tab-${name}` });
    button.dataset.tab = name;
    button.setAttribute("aria-controls", "paper");
    button.onclick = () => {
      tab = name;
      $("#paper").scrollTo(0, 0);
      draw();
    };
    return button;
  }),
);
$("#tabs").onkeydown = (event) => {
  const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
  if (!step) return;
  const buttons = [...document.querySelectorAll("#tabs button")];
  const next = buttons[(buttons.findIndex((button) => button.dataset.tab === tab) + step + 3) % 3];
  next.click();
  next.focus();
};
$("#example").onchange = (event) => load(event.target.value);
$("#run").onclick = run;
$("#language").onclick = () => {
  language = language === "pt" ? "en" : "pt";
  label();
};
$("#code").oninput = () => {
  drawGutter();
  clearTimeout(typing);
  typing = setTimeout(run, 500);
};
$("#code").onscroll = () => ($("#gutter").scrollTop = $("#code").scrollTop);
$("#code").onkeydown = (event) => {
  if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
    event.preventDefault();
    run();
  }
};

start();
label();
load(query.get("example"));
