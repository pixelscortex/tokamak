export const windowStateModule = "tokamaq:window-state";
export const readWindowState = "tokamaq:readWindowState";
export const writeWindowState = "tokamaq:writeWindowState";

export function isWindowStateFunction(name: string): boolean {
  return name === readWindowState || name === writeWindowState;
}
