import { expect, test } from "bun:test";
import { serverBinaryCandidates } from "../tools/server-binary";

test("start only accepts the server build of the requested profile", () => {
  expect(serverBinaryCandidates("start", "debug", "")).toEqual(["target/debug/tokamaq-server"]);
});

test("stop and status look for the server build in both profiles", () => {
  for (const command of ["stop", "status"]) {
    const candidates = serverBinaryCandidates(command, "debug", ".exe");
    expect(candidates).toEqual(["target/debug/tokamaq-server.exe", "target/release/tokamaq-server.exe"]);
  }
});
