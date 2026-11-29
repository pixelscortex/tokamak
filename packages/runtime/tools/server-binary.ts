/**
 * Where `server:start`, `server:stop` and `server:status` look for the server
 * executable, in order of preference.
 *
 * `start` only accepts the build of the requested profile. `stop` and `status`
 * need the executable just to locate a running local server, so they also
 * accept the other profile's build.
 */
export function serverBinaryCandidates(command: string, profile: string, suffix: string): string[] {
  const other = profile === "debug" ? "release" : "debug";
  const current = `target/${profile}/tokamaq-server${suffix}`;
  if (command === "start") return [current];
  return [current, `target/${other}/tokamaq-server${suffix}`];
}
