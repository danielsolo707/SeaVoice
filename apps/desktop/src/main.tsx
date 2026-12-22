import "@seavoice/sea-glass-kit/sea-glass.css"
import "@seavoice/sea-glass-kit/sea-glass-components.css"
import "@seavoice/sea-glass-kit/rtl.css"
import "./styles/app.css"

import { render } from "solid-js/web"
import { App } from "./App.js"

const root = document.getElementById("root")
if (root) {
  render(() => <App />, root)
}
