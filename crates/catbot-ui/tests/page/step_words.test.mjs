import test from "node:test";
import assert from "node:assert/strict";
import { commandTarget, stepWords, describeRun } from "../../assets/js/chat/step_words.js";

test("commands read as what they are for", () => {
  for (const [command, target] of [
    ["python3 scrape.py --pages 40", "scrape.py"],
    ["cd ~/projects/acme && python3 scrape.py --pages 40 --out leads.csv", "scrape.py"],
    ["pnpm test", "pnpm test"], ["npm run build", "npm run build"],
    ["uv run scripts/report.py", "uv run report.py"],
    ["python -m pytest tests/unit -x", "pytest"],
    ["node ./scripts/build.mjs --prod", "build.mjs"],
    ["bash scripts/deploy.sh staging", "deploy.sh"], ["./scrape.py", "scrape.py"],
    ["/bin/zsh -lc 'cd /work && make -j 8 build'", "make build"],
    ["git -C /work/repo status --short", "git status"],
    ["sudo -u www-data python3 /srv/app/migrate.py", "migrate.py"],
    ["timeout -s KILL 300 node crawl.js", "crawl.js"],
    ["cat leads.csv | python analyze.py", "analyze.py"],
    ["curl -sS -H 'Accept: application/json' https://api.github.com/repos/x/y", "curl api.github.com"],
    ["sleep 600", "sleep 600"], ["ls -la", "ls"], ["(cd web && pnpm build)", "pnpm build"],
    ["powershell.exe -Command \"python C:\\work\\scrape.py\"", "scrape.py"],
    ["python app.py 2>&1 | tee run.log", "app.py"],
    ["cargo test -q -p catbot", "cargo test"], ["for f in *.png; do echo $f; done", "for f"], ["   ", ""],
  ]) assert.equal(commandTarget(command), target, command);
});

test("an assignment's value is never shown", () => {
  assert.equal(commandTarget("DATABASE_URL=postgres://ada:hunter2@db/leads REGION=eu python3 scrape.py"), "scrape.py");
  assert.equal(commandTarget("export API_HOST=internal.example && env -i FOO=bar node run.js"), "run.js");
  assert.equal(commandTarget("make deploy STAGE=prod"), "make deploy");
});

test("steps read in plain words", () => {
  assert.equal(stepWords("run_command", "", { command: "cargo test" }).now, "Running cargo test");
  assert.equal(stepWords("Read", "/home/you/notes/plan.md").done, "Read plan.md");
  assert.equal(stepWords("file_edit", "", { path: "C:\\work\\app.py" }).now, "Editing app.py");
  assert.equal(stepWords("WebFetch", "https://www.example.com/a?b=1").now, "Reading example.com");
  assert.equal(stepWords("mcp__notes__list_open_items", "").done, "Used list open items");
  assert.equal(describeRun(["Read", "Read", "Bash"]), "3 steps · Read ×2, Bash");
});
