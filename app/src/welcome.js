// @ts-check
// Welcome window, shown once: the short video (welcome.mp4, shipped next to the page) and three steps.
import { applyTheme, appIcon, fontsReady, invoke, isMac, setHTML } from "./common.js";

const root = /** @type {HTMLElement} */ (document.getElementById("welcome"));
applyTheme(new URLSearchParams(location.search).get("theme"));

const where = isMac ? "dans la barre en haut de l’écran" : "en bas à droite, près de l’heure";
const keys = isMac ? "⌥⌘C" : "Ctrl+Alt+C";
setHTML(root, `
  <div class="video">${appIcon(64)}<video src="welcome.mp4" autoplay muted playsinline loop></video></div>
  <ol>
    <li><b>1</b><span>Clique sur l’anneau ${where}, ou fais <kbd>${keys}</kbd></span></li>
    <li><b>2</b><span>Choisis un compte libre, en vert</span></li>
    <li><b>3</b><span>Claude redémarre sur ce compte</span></li>
  </ol>
  <button class="btn primary" data-go>Ouvrir les comptes</button>`);

const video = /** @type {HTMLVideoElement} */ (root.querySelector("video"));
// Until the video is shipped the slot shows the app icon; once it plays, the video covers it.
video.addEventListener("playing", () => video.setAttribute("data-ok", ""));
root.querySelector("[data-go]")?.addEventListener("click", () => invoke("welcome_done"));
fontsReady().then(() => invoke("welcome_ready"));
