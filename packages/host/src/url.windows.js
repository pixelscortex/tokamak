import url from "tokamaq:url";
import { fileURLToPath } from "tokamaq:file-url";

export * from "tokamaq:url";
export { fileURLToPath };
export default { ...url, fileURLToPath };
