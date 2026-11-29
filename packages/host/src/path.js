import path from "tokamaq:path";

export * from "tokamaq:path";

// LLRT defines these on the default object but leaves the named exports unset.
export const { sep, delimiter } = path;
export const posix = { ...path, sep, delimiter };
posix.posix = posix;

export default posix;
