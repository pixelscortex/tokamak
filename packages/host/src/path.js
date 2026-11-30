import path from "tokamaq:path";

export * from "tokamaq:path";

// LLRT defines these on the default object but leaves the named exports unset.
export const { sep, delimiter } = path;

// Node answers "" for two spellings of one folder. LLRT answers "." unless the
// strings are equal, so on Windows `C:/repo` (Git) and `C:\repo` (the system)
// gave ".", and a Git pathspec built from it matched nothing.
export function relative(from, to) {
  const answer = path.relative(from, to);
  return answer === "." ? "" : answer;
}

export const posix = { ...path, sep, delimiter, relative };
posix.posix = posix;

export default posix;
