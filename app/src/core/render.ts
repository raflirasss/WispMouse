// Draws the whole window again.
import { setActionCaps } from "../buttons/actions";
import { caps } from "./limits";
import { app } from "./state";
import { applyCaps } from "./tabs";
import { renderBody } from "../mouse/body";
import { renderFooter } from "../mouse/footer";
import { renderHeader } from "../mouse/header";
import { renderUndo } from "../pages/history";
import { setLightDev } from "../pages/light";
import { renderPresets } from "../pages/presets";
import { setScreenDev } from "../pages/screen";

export function render() {
  if (app.draft && !app.sending && app.draftProfile !== (app.dev?.profile ?? null)) app.draft = null; // edits made on another onboard profile
  setActionCaps(caps());
  applyCaps();
  setLightDev(app.dev);
  setScreenDev(app.dev);
  renderHeader();
  renderBody();
  renderFooter();
  renderPresets();
  renderUndo();
}
