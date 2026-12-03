"""Time the four find-references requests of LSP_REFERENCES_SPEED.md against `aipl lsp`.

Run from the repository root, after `cargo build --release`:

    python3 scripts/measure_references.py

Each request gets a fresh server, is made once the document's own check is in and the workspace is
indexed ("cold"), and then made again ("repeated"). The server's own timing lines are printed after
each. With `--no-index` the server is not told it is initialized, so it indexes nothing.
"""
import json, os, subprocess, sys, tempfile, time

root = os.getcwd()
binary = os.path.join(root, "target/release/aipl")
logs = tempfile.mkdtemp()
source = "crates/aipl-codegen/src/"
# label, file, snippet the cursor is put in, offset of the cursor within the snippet
REQUESTS = [
    ("local", source + "lint/constant_alias.aipl", "let Let(local,", 8),
    ("private function", source + "lint/constant_alias.aipl", "fn alias_hit(", 3),
    ("pub function in expr.aipl", source + "lint/constant_alias.aipl", "Let, descendants_of_kind }", 5),
    ("builtin `len`", source + "lint/constant_alias.aipl", "    len,\n", 4),
]

def send(server, message):
    body = json.dumps({"jsonrpc": "2.0", **message}).encode()
    server.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    server.stdin.flush()

def receive(server):
    length = None
    while True:
        line = server.stdout.readline()
        if not line:
            raise SystemExit("server closed")
        if line == b"\r\n":
            return json.loads(server.stdout.read(length))
        if line.lower().startswith(b"content-length"):
            length = int(line.split(b":")[1])

def until(server, wanted):
    while True:
        message = receive(server)
        if wanted(message):
            return message

for number, (label, file, snippet, past) in enumerate(REQUESTS):
    path = os.path.join(root, file)
    text = open(path).read()
    offset = text.index(snippet) + past
    line = text.count("\n", 0, offset)
    position = {"line": line, "character": offset - (text.rfind("\n", 0, offset) + 1)}
    uri = "file://" + path
    log = os.path.join(logs, f"references_{number}.log")
    server = subprocess.Popen([binary, "lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=open(log, "w"), cwd=root)
    send(server, {"id": 0, "method": "initialize", "params": {"rootUri": "file://" + root}})
    until(server, lambda m: m.get("id") == 0)
    indexes = "--no-index" not in sys.argv
    if indexes:
        send(server, {"method": "initialized", "params": {}})
    send(server, {"method": "textDocument/didOpen", "params": {"textDocument": {
        "uri": uri, "languageId": "aipl", "version": 1, "text": text}}})
    # Wait for the document's own check, as an editor has had time to.
    until(server, lambda m: m.get("method") == "textDocument/publishDiagnostics")
    while indexes and "\nindex:" not in "\n" + open(log).read():
        time.sleep(0.2)
    print(f"== {label}", flush=True)
    for run, name in ((1, "cold"), (2, "repeated")):
        started = time.monotonic()
        send(server, {"id": run, "method": "textDocument/references", "params": {
            "textDocument": {"uri": uri}, "position": position,
            "context": {"includeDeclaration": True}}})
        reply = until(server, lambda m: m.get("id") == run)
        took = time.monotonic() - started
        found = len(reply["result"]) if "result" in reply else reply["error"]["message"]
        memory = subprocess.run(["ps", "-o", "rss=", "-p", str(server.pid)],
                                capture_output=True, text=True).stdout.strip()
        print(f"{name}: {took:.2f}s, found {found}, rss {int(memory) // 1024} MB", flush=True)
    print(open(log).read(), flush=True)
    server.kill()
    server.wait()
