// The frame around the app.
// With the panel open the page holds the app in a frame of its own, with the panel next to it: the app keeps a real
// window size (its narrow layout, menus and tooltips stay right) and nothing is covered. The app in the frame draws
// the panel into the outer page.
export const OPEN = "wisp-dev-open";
const PANEL_W = 312;
const MIN_APP_W = 960; // smaller than this the app is shown scaled down
export const framed = window !== window.top && !!parent.document.querySelector(".dv-frame");
if (!framed && window === window.top && sessionStorage.getItem(OPEN)) {
  if (document.readyState === "loading") await new Promise((ok) => addEventListener("DOMContentLoaded", ok));
  const frame = document.createElement("iframe");
  frame.className = "dv-frame";
  frame.title = "Wispmouse";
  frame.src = location.href;
  const fit = () => {
    const w = Math.max(300, innerWidth - PANEL_W);
    const k = Math.min(1, w / MIN_APP_W);
    frame.style.cssText = `width:${w / k}px;height:${innerHeight / k}px;transform:scale(${k})`;
  };
  addEventListener("resize", fit);
  fit();
  document.documentElement.classList.add("dv-shell");
  document.body.replaceChildren(frame);
  await new Promise(() => {}); // the app itself only runs inside the frame
}

