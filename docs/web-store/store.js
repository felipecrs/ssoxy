// Points each `.popup` frame at the popup page `cargo xtask store-images` built, passing the
// frame's state: the tab's URL and the sites already allowed.
const popup = new URLSearchParams(location.search).get("popup");
for (const frame of document.querySelectorAll(".popup")) {
  frame.src = `${popup}?${frame.dataset.state}`;
}
