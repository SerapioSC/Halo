import "./app.css";

import { mount } from "svelte";

import App from "./App.svelte";

const target = document.getElementById("app");
if (!target) throw new Error("missing #app");

// Dev only: `?scene=orbs` shows the orb's states side by side.
const gallery =
  import.meta.env.DEV && location.search.includes("scene=orbs") ? (await import("./lib/OrbGallery.svelte")).default : null;

export default gallery ? mount(gallery, { target }) : mount(App, { target });
