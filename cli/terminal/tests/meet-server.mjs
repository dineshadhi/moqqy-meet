// A meet server on this machine for the terminal client's tests: the
// meet library's room logic (public/moqqy/meet/server/memory.js) behind
// the same HTTP and WebSocket routes as the Worker, in plain Node.
//
//   node cli/terminal/tests/meet-server.mjs [port] [relay URL]
//
// Prints "listening <port>" once ready. With "--serve-app" it also serves
// public/ (the browser app), as the Worker does.
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { createServer } from "node:http";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { MemoryServer } from "../../../public/moqqy/meet/server/memory.js";

const args = process.argv.slice(2);
const serveApp = args.includes("--serve-app");
const [portArg, relayArg] = args.filter((a) => !a.startsWith("--"));
const port = Number(portArg ?? 0);
const relay = relayArg ?? null;
const PUBLIC = fileURLToPath(new URL("../../../public/", import.meta.url));

const rooms = new MemoryServer();
setInterval(() => {
  for (const room of rooms.rooms.values()) room.tick().catch(() => {});
}, 500).unref();

function json(res, status, body) {
  res.writeHead(status, { "Content-Type": "application/json; charset=utf-8" });
  res.end(JSON.stringify(body));
}

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".json": "application/json" };

const server = createServer(async (req, res) => {
  const url = new URL(req.url, "http://localhost");
  if (url.pathname === "/api/config") {
    return json(res, 200, { title: "Test meet", accent: "", features: [], create: "open", turnstileSiteKey: "", maxParticipants: 0, media: !!relay });
  }
  if (url.pathname === "/api/meet" && req.method === "POST") {
    const room = await rooms.create();
    return json(res, 201, { room });
  }
  const info = url.pathname.match(/^\/api\/meet\/([^/]+)\/?$/);
  if (info) {
    const room = rooms.rooms.get(info[1]);
    const body = room ? await room.core.info() : { exists: false };
    if (relay && body.exists) body.relay = relay;
    return json(res, 200, body);
  }
  if (url.pathname.startsWith("/api/")) return json(res, 404, { error: "not found" });
  if (!serveApp) return json(res, 404, { error: "not found" });
  // The browser app: any page that is not a file is the app's index.
  let path = normalize(decodeURIComponent(url.pathname)).replace(/^(\.\.[/\\])+/, "");
  let file = join(PUBLIC, path);
  try {
    if (path.endsWith("/") || !extname(path)) file = join(PUBLIC, "index.html");
    const body = await readFile(file);
    res.writeHead(200, { "Content-Type": TYPES[extname(file)] ?? "application/octet-stream" });
    res.end(body);
  } catch {
    json(res, 404, { error: "not found" });
  }
});

// A small WebSocket server (RFC 6455): text frames, close and ping only,
// which is all the meet protocol uses.
server.on("upgrade", async (req, socket) => {
  const url = new URL(req.url, "http://localhost");
  const match = url.pathname.match(/^\/api\/meet\/([^/]+)\/ws$/);
  const key = req.headers["sec-websocket-key"];
  if (!match || !key) {
    socket.end("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
    return;
  }
  const accept = createHash("sha1").update(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest("base64");
  socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
  socket.setNoDelay(true);
  const room = rooms.room(match[1]);
  let open = true;
  const frame = (opcode, payload) => {
    const len = payload.length;
    const head = len < 126 ? Buffer.from([0x80 | opcode, len]) : len < 65536 ? Buffer.from([0x80 | opcode, 126, len >> 8, len & 255]) : null;
    if (!head) throw new Error("frame too long");
    socket.write(Buffer.concat([head, payload]));
  };
  const conn = {
    send(text) {
      if (open) frame(1, Buffer.from(text));
    },
    close(code = 1000, reason = "") {
      if (!open) return;
      open = false;
      const r = Buffer.from(reason);
      frame(8, Buffer.concat([Buffer.from([code >> 8, code & 255]), r]));
      socket.end();
    },
  };
  // Rooms that do not exist refuse with 4404, as the Durable Object does.
  if (!(await room.core.info()).exists) {
    conn.close(4404, "not-found");
    return;
  }
  await room.open(conn, { relay, identity: null });
  let buffer = Buffer.alloc(0);
  socket.on("data", (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
    for (;;) {
      if (buffer.length < 2) return;
      const opcode = buffer[0] & 0x0f;
      const masked = (buffer[1] & 0x80) !== 0;
      let len = buffer[1] & 0x7f;
      let at = 2;
      if (len === 126) {
        if (buffer.length < 4) return;
        len = buffer.readUInt16BE(2);
        at = 4;
      } else if (len === 127) {
        if (buffer.length < 10) return;
        len = Number(buffer.readBigUInt64BE(2));
        at = 10;
      }
      const maskAt = at;
      if (masked) at += 4;
      if (buffer.length < at + len) return;
      const payload = Buffer.from(buffer.subarray(at, at + len));
      if (masked) for (let i = 0; i < len; i++) payload[i] ^= buffer[maskAt + (i % 4)];
      buffer = buffer.subarray(at + len);
      if (opcode === 1) room.message(conn, payload.toString("utf8"));
      else if (opcode === 9) frame(10, payload);
      else if (opcode === 8) {
        const code = payload.length >= 2 ? payload.readUInt16BE(0) : 1005;
        if (open) {
          open = false;
          frame(8, payload.subarray(0, 2));
          socket.end();
        }
        room.closed(conn, code);
      }
    }
  });
  const gone = () => {
    if (open) {
      open = false;
      room.closed(conn, 1006);
    }
  };
  socket.on("close", gone);
  socket.on("error", gone);
});

server.listen(port, "127.0.0.1", () => {
  console.log(`listening ${server.address().port}`);
});
