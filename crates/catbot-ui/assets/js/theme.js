// Dark glass is the look of the board. Light, or with the system, is a choice kept on this device.
const KEY = "catbot_v2_theme";
export const THEMES = [["dark", "Dark glass"], ["light", "Light"], ["system", "Same as the system"]];
export const theme = () => localStorage.getItem(KEY) || "dark";
const light = matchMedia("(prefers-color-scheme: light)");
function apply() {
  const now = theme();
  document.documentElement.dataset.theme = now === "system" ? (light.matches ? "light" : "dark") : now;
}
export function setTheme(next) { localStorage.setItem(KEY, next); apply(); }
export function startTheme() { light.addEventListener("change", apply); apply(); }
