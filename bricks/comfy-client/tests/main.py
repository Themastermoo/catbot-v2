"""A stand-in for ComfyUI, started the way ComfyUI is (main.py --listen --port). It has one saved
workflow, "portrait", and answers a run with one picture. A prompt with "slow" in it stays in the
queue; one with "bad" fails. What it's asked goes to the file FAKE_LOG names, or log beside it."""
import argparse, json, os, uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

here = os.path.dirname(os.path.abspath(__file__))
args = argparse.ArgumentParser(); args.add_argument("--listen"); args.add_argument("--port", type=int); args = args.parse_args()
assert args.listen == "127.0.0.1"
INFO = {
    "CLIPTextEncode": {"input": {"required": {"text": ["STRING", {}]}}, "display_name": "Prompt", "category": "conditioning"},
    "KSampler": {"input": {"required": {"seed": ["INT", {}], "positive": ["CONDITIONING", {}]}}, "display_name": "KSampler"},
    "LoadImage": {"input": {"required": {"image": ["STRING", {}]}}},
    "SaveImage": {"input": {"required": {"images": ["IMAGE", {}]}}, "output_node": True},
}
SAVED = {
    "6": {"class_type": "CLIPTextEncode", "inputs": {"text": "a cat"}, "_meta": {"title": "Positive"}},
    "3": {"class_type": "KSampler", "inputs": {"seed": 1, "positive": ["6", 0]}, "_meta": {"title": "KSampler"}},
    "9": {"class_type": "SaveImage", "inputs": {"images": ["3", 0]}, "_meta": {"title": "Save"}},
}
JOBS = {}

def log(what):
    with open(os.path.join(here, "log"), "a") as f: f.write(json.dumps(what) + "\n")

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def reply(self, body, kind="application/json", status=200):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status); self.send_header("content-type", kind); self.send_header("content-length", str(len(data))); self.end_headers(); self.wfile.write(data)
    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/system_stats": self.reply({"system": {"comfyui_version": "0.9"}, "devices": [{"name": "Fake card", "vram_total": 1 << 34, "vram_free": 1 << 33}]})
        elif path == "/object_info": self.reply(INFO)
        elif path == "/models": self.reply(["checkpoints", "loras"])
        elif path == "/queue": self.reply({"queue_running": [[0, j, g] for j, g in JOBS.items() if "slow" in json.dumps(g)], "queue_pending": []})
        elif path == "/userdata": self.reply(["portrait.json"])
        elif path == "/userdata/workflows%2Fportrait.json": self.reply(SAVED)
        elif path.startswith("/history/"):
            job = path.split("/")[-1]; text = json.dumps(JOBS.get(job, "slow"))
            if "slow" in text: self.reply({})
            elif "bad" in text: self.reply({job: {"status": {"status_str": "error", "messages": [["execution_error", {"node_type": "KSampler", "node_id": "3", "exception_message": "out of memory"}]]}}})
            else: self.reply({job: {"status": {"completed": True}, "outputs": {"9": {"images": [{"filename": "../sly.png", "subfolder": "", "type": "output"}]}}}})
        elif path == "/view": self.reply(b"\x89PNG-fake", "image/png")
        else: self.reply({}, status=404)
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        if self.path == "/upload/image": log({"upload": body.decode("latin1")[:300]}); self.reply({"name": "in.png", "subfolder": ""}); return
        body = json.loads(body); log({self.path: body})
        if self.path == "/prompt":
            job = str(uuid.uuid4()); JOBS[job] = body["prompt"]; self.reply({"prompt_id": job})
        elif self.path == "/interrupt": JOBS.pop(body["prompt_id"], None); self.reply({})
        else: self.reply({})

ThreadingHTTPServer(("127.0.0.1", args.port), H).serve_forever()
