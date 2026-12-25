// A tool step in plain words: "Running scrape.py" while it runs, "Ran scrape.py" after. A command
// is named by what it is for, past `cd`, wrappers and assignments; an assignment's value is never
// shown. After V1's step_words.rs (its phrases: Apache-2.0, see NOTICE).

const cut = (text, most) => {
  const clean = String(text).replace(/[\s\u0000-\u001f]+/g, " ").trim();
  const chars = [...clean];
  return chars.length > most ? `${chars.slice(0, most - 1).join("").trimEnd()}…` : clean;
};
const words = (s) => new Set(s.split(" "));

const PREPARING = words("cd pushd popd export set unset source . alias true : shopt ulimit umask trap mkdir touch clear nvm pyenv conda deactivate chmod eval");
const PLUMBING = words("echo printf cat tee head tail grep egrep rg sort uniq wc sed awk cut tr jq xargs less more column sleep date wait test [ ls pwd which");
const WRAPPERS = { sudo: "ugCDhprtUT", doas: "uC", env: "uSC", nice: "n", ionice: "cnp", timeout: "sk", stdbuf: "ioe", nohup: "", time: "", exec: "", command: "", builtin: "", "xvfb-run": "", unbuffer: "" };
const SHELLS = words("sh bash zsh dash ksh fish");
const INTERPRETERS = /^(?:python[\d.]*|pypy[\d.]*|node|nodejs|deno|bun|ruby|perl|php|rscript|tsx|ts-node|pwsh|powershell|lua|julia|java|sh|bash|zsh|dash|ksh|fish)$/i;
const SCRIPT = /\.(?:py|js|mjs|cjs|ts|mts|tsx|sh|bash|zsh|rb|pl|php|lua|r|jl|ps1|jar)$/i;

const base = (word) => word.replace(/[/\\]+$/, "").split(/[/\\]/).pop() || word;
const isAssignment = (w) => /^[A-Za-z_]\w*=/.test(w);
const isFlag = (w) => w.length > 1 && w.startsWith("-");
const numberish = (w) => /^\d[\w.]*$/.test(w || "");

function segments(command) {
  const out = [];
  let now = "";
  let quote = "";
  let depth = 0;
  for (let i = 0; i < command.length; i++) {
    const c = command[i];
    if (quote) {
      now += c;
      if (c === "\\" && quote === '"' && i + 1 < command.length) now += command[++i];
      else if (c === quote) quote = "";
      continue;
    }
    if (c === "\\" && i + 1 < command.length) { now += c + command[++i]; continue; }
    if (c === "'" || c === '"' || c === "`") quote = c;
    if (c === "(") depth++;
    if (c === ")") depth = Math.max(0, depth - 1);
    const redirect = c === "&" && (/[<>]/.test(command[i - 1] || "") || command[i + 1] === ">");
    if (!quote && !depth && !redirect && /[;|&\n]/.test(c)) { out.push(now); now = ""; } else now += c;
  }
  return [...out, now].map((s) => s.trim()).filter(Boolean);
}

function splitWords(segment) {
  const out = [];
  let word = "";
  let started = false;
  let quote = "";
  for (let i = 0; i < segment.length; i++) {
    const c = segment[i];
    const next = segment[i + 1] || "";
    if (quote) {
      if (c === quote) quote = "";
      else if (c === "\\" && quote === '"' && next && '"\\$`'.includes(next)) word += segment[++i];
      else word += c;
    } else if (c === "'" || c === '"') { quote = c; started = true; } else if (c === "\\" && next && "\"\\$`' &|;()<>".includes(next)) { word += segment[++i]; started = true; } else if (/\s/.test(c)) {
      if (started) out.push(word);
      word = "";
      started = false;
    } else { word += c; started = true; }
  }
  if (started) out.push(word);
  return out;
}

function programOf(list) {
  let i = 0;
  for (;;) {
    while (list[i] !== undefined && isAssignment(list[i])) i++;
    if (list[i] === undefined) return null;
    const name = base(list[i]).replace(/\.exe$/i, "");
    if (!Object.hasOwn(WRAPPERS, name)) return [name, list.slice(i + 1)];
    i++;
    while (list[i] !== undefined && (isFlag(list[i]) || isAssignment(list[i]))) {
      const letter = /^-([A-Za-z])$/.exec(list[i])?.[1];
      i++;
      if (letter && (WRAPPERS[name].includes(letter) || numberish(list[i]))) i++;
    }
    if (name === "timeout" && /^\d+(\.\d+)?[smhd]?$/.test(list[i] || "")) i++;
  }
}

const plainArgs = (args) => args.filter((w, i) => w.trim() && !isFlag(w) && !isAssignment(w) && !(numberish(w) && /^-[A-Za-z]$/.test(args[i - 1] || "")));
const shortArg = (w) => siteOf(w) || cut(/[/\\]/.test(w) ? base(w) : w, 40);

function interpreterTarget(name, args) {
  const lower = name.toLowerCase();
  const at = args.findIndex((w) => (SHELLS.has(lower) ? /^-[a-z]*c[a-z]*$/.test(w) : /^(?:pwsh|powershell)$/.test(lower) && /^-c(?:ommand)?$/i.test(w)));
  if (at !== -1 && args[at + 1]) return commandTarget(args.slice(at + 1).join(" ")) || name;
  for (let i = 0; i < args.length; i++) {
    const w = args[i];
    if (w === "-m" && args[i + 1]) return args[i + 1];
    if (/^(?:-c|-e|--eval|-p|--print)$/.test(w)) return name;
    if (w === "-jar" && args[i + 1]) return base(args[i + 1]);
    if (/^-[WXI]$/.test(w)) { i++; continue; }
    if (isFlag(w)) continue;
    if (/^(?:deno|bun)$/.test(lower) && /^(?:run|test|task)$/.test(w)) {
      const first = plainArgs(args.slice(i + 1))[0];
      return first ? (SCRIPT.test(first) ? base(first) : `${name} ${w} ${shortArg(first)}`) : `${name} ${w}`;
    }
    return base(w);
  }
  return name;
}

const RUNNER = /^(?:npm|pnpm|yarn|bun|uv|poetry|pdm|hatch|deno|pipenv|rye)$/;
const RUNNER_VERB = /^(?:run|exec|x|dlx|run-script|task)$/;

function segmentTarget(segment) {
  const inner = /^\(([\s\S]*)\)$/.exec(segment);
  if (inner) return commandTarget(inner[1]);
  const found = programOf(splitWords(segment));
  if (!found || !found[0]) return "";
  let [name, args] = found;
  if (SCRIPT.test(name)) return name;
  if (INTERPRETERS.test(name)) return interpreterTarget(name, args);
  // `git -C /work/repo status`: the folder is not what it does.
  if (name === "git") args = args.filter((_, i) => !/^-[Cc]$/.test(args[i - 1] || ""));
  const plain = plainArgs(args);
  const site = plain.map(siteOf).find(Boolean);
  if (site) return `${name} ${site}`;
  if (!plain[0]) return name;
  if (RUNNER.test(name) && RUNNER_VERB.test(plain[0]) && plain[1]) return `${name} ${plain[0]} ${shortArg(plain[1])}`;
  return `${name} ${shortArg(plain[0])}`;
}

/** What a command is for, or "". */
export function commandTarget(command) {
  const parts = segments(command);
  const names = parts.map((s) => programOf(splitWords(s.replace(/^\(/, "")))?.[0] || "");
  let at = names.findIndex((n) => n && !PREPARING.has(n) && !PLUMBING.has(n));
  if (at === -1) at = names.findIndex((n) => n && !PREPARING.has(n));
  return parts.length ? cut(segmentTarget(parts[Math.max(0, at)]), 60) : "";
}

function siteOf(raw) {
  if (!/^https?:\/\//i.test(raw)) return "";
  try { return new URL(raw).hostname.replace(/^www\./, ""); } catch { return ""; }
}

const KINDS = [
  ["command", /^(?:bash|shell|terminal|exec|command|runcommand|localshell|execcommand|runshellcommand|powershell|shellrun)$/],
  ["web", /websearch|searchweb|googlesearch|bravesearch|bingsearch|tavily|duckduckgo|internetsearch/],
  ["fetch", /webfetch|fetch|readpage|readurl|getpage|scrape|crawl/],
  ["write", /^(?:write|writefile|createfile|filewrite)$/],
  ["edit", /^(?:edit|multiedit|notebookedit|strreplace|replace|applypatch|fileedit|editfile)$/],
  ["read", /^(?:read|readfile|view|openfile|fileread|projectreadfile)$/],
  ["search", /^(?:grep|glob|find|search|ls|list|listfiles|listdir|filesearch|codesearch|filelist|filegrep|fileglob)$/],
  ["memory", /^memorysearch$/],
  ["screen", /screenshot|screencapture/],
  ["computer", /^(?:click|type|keypress|press|scroll|computer)$/],
  ["page", /^pagepublish$/],
  ["handoff", /^(?:delegatebot|teamdelegate|handoff|task|agent)$/],
  ["ask", /^(?:askbot|sendmessage)$/],
];
const FIXED = {
  search: ["Searching", "Searched files"], memory: ["Looking in memory", "Looked in memory"], screen: ["Looking at the screen", "Looked at the screen"],
  computer: ["Using the screen", "Used the screen"], page: ["Publishing a page", "Published a page"], handoff: ["Handing off a task", "Handed off a task"], ask: ["Asking a teammate", "Asked a teammate"],
};
const AIMED = {
  command: ["Running", "Ran", "a command"], web: ["Searching the web for", "Searched the web for", ""], fetch: ["Reading", "Read", "a page"],
  read: ["Reading", "Read", "a file"], write: ["Writing", "Wrote", "a file"], edit: ["Editing", "Edited", "a file"],
};

/** The one-line gist of a step's arguments, when the server gives none. */
function gist(args) {
  if (typeof args === "string") return args;
  for (const k of ["command", "cmd", "script", "path", "file_path", "file", "url", "query", "pattern", "goal", "to_bot"]) if (typeof args?.[k] === "string") return args[k];
  return "";
}

/** `{ now, done }` for a step. */
export function stepWords(tool, summary, args) {
  const name = String(tool || "").replace(/^mcp__.+?__/, "");
  const flat = name.replace(/[^A-Za-z0-9]/g, "").toLowerCase();
  const kind = KINDS.find(([, re]) => re.test(flat))?.[0];
  if (FIXED[kind]) return { now: FIXED[kind][0], done: FIXED[kind][1] };
  if (!kind) {
    const said = name.replace(/[_-]+/g, " ").trim();
    return said ? { now: `Using ${said}`, done: `Used ${said}` } : { now: "Working", done: "Worked" };
  }
  const about = gist(args) || String(summary || "").trim();
  const target = { command: () => commandTarget(about), web: () => (about ? `“${cut(about, 60)}”` : ""), fetch: () => siteOf(about) }[kind]?.() ?? cut(base(about), 60);
  const [now, done, some] = AIMED[kind];
  if (!target && kind === "web") return { now: "Searching the web", done: "Searched the web" };
  return { now: `${now} ${target || some}`, done: `${done} ${target || some}` };
}

/** "3 steps · Read ×2, Bash". */
export function describeRun(tools) {
  const counts = new Map();
  for (const t of tools) counts.set(t, (counts.get(t) || 0) + 1);
  const names = [...counts].map(([n, c]) => (c > 1 ? `${n} ×${c}` : n));
  return `${tools.length} steps · ${names.slice(0, 3).join(", ")}${names.length > 3 ? ` +${names.length - 3} more` : ""}`;
}
