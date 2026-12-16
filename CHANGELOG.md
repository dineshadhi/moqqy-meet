# Changelog

## 0.1.0 (unreleased)

The first version.

- `Room`: join and leave, people, chat, app signals, reconnecting on its own, and media over MoQ (camera, microphone and screen) through moqqy's browser client.
- `moqqy-meet/cloudflare`: a room Durable Object and the Worker routes to make and join rooms, with checks for who may create and join.
- `moqqy-meet/server`: the room logic with no I/O (`RoomCore`) and an in-memory server.
- TypeScript declarations, an example app, and tests from units to two people in a call in headless Chrome.
