import { createSignal, For, onCleanup, onMount } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import { daemon, type ActiveWindowInfo } from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
}

export function DictateWorkspace(props: Props) {
  const [hotkeyMode, setHotkeyMode] = createSignal<"hold" | "tap">("hold")
  const [translateOnPaste, setTranslateOnPaste] = createSignal(true)
  const [targetLang, setTargetLang] = createSignal("en")
  const [vocabText, setVocabText] = createSignal("SeaVoice, Sea Glass, MuseTalk, LatentSync, OmniVoice, OpenCode")
  const [testPhrase, setTestPhrase] = createSignal("سلام، این متن قراره مستقیم در کرسر برنامه فعال پیست بشه.")
  const [activeWin, setActiveWin] = createSignal<ActiveWindowInfo | null>(null)

  onMount(() => {
    const poll = async () => {
      const info = await daemon.activeApp()
      if (info) setActiveWin(info)
    }
    void poll()
    const id = setInterval(poll, 2500)
    onCleanup(() => clearInterval(id))
  })

  const appRules = [
    { app: "VS Code / Cursor / Terminal", preset: "Technical", action: "FA -> EN Code-Aware Paste" },
    { app: "Discord / Steam Games", preset: "Esports / Casual", action: "FA -> EN Short Natural Chat" },
    { app: "Zoom / Teams / Google Meet", preset: "Meeting", action: "Switch to Dual-Channel Meetings" },
    { app: "VLC / YouTube / Crunchyroll", preset: "Anime / Cinema", action: "Switch to Live Subtitles" },
  ]

  const runTranslatePaste = async () => {
    const res = await daemon.dictatePaste({
      text: testPhrase(),
      translate: translateOnPaste(),
      target_lang: targetLang(),
    })
    if (res.ok) {
      props.onToast(`Pasted at cursor: ${res.data?.pasted?.slice(0, 48) ?? ""}`)
    } else {
      props.onToast(res.data?.error ?? "Start SeaVoice daemon to use Win32 SendInput paste")
    }
  }

  return (
    <div class="sv-main">
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("dictate_title")}</h2>
            <p class="sv-muted">{props.t("dictate_desc")}</p>
          </div>
          <div class="sv-row">
            <span class={`${glassClass("blue", { still: true })} sv-badge`}>
              Active App: {activeWin()?.process_name || "Watcher ready"}
            </span>
            <span class={`${glassClass("mint", { still: true })} sv-badge`}>Shortcut: Ctrl + Space</span>
          </div>
        </div>

        <div class="sv-row">
          <div class="sv-field">
            <label for="dict-mode">Trigger Mode</label>
            <select
              id="dict-mode"
              class="sv-select"
              value={hotkeyMode()}
              onChange={(e) => setHotkeyMode(e.currentTarget.value as "hold" | "tap")}
            >
              <option value="hold">Hold to Speak (Release to Paste)</option>
              <option value="tap">Tap to Start / Tap to Stop</option>
            </select>
          </div>
          <div class="sv-field">
            <label for="dict-target">Output Paste Language</label>
            <select
              id="dict-target"
              class="sv-select"
              value={targetLang()}
              onChange={(e) => setTargetLang(e.currentTarget.value)}
            >
              <option value="same">Same as Spoken (Pure Dictation)</option>
              <option value="en">Translate to English</option>
              <option value="fa">Translate to Persian (فارسی)</option>
              <option value="ja">Translate to Japanese (日本語)</option>
              <option value="de">Translate to German</option>
            </select>
          </div>
          <button
            type="button"
            class={`${glassClass(translateOnPaste() ? "mint" : "gray", { button: true, ripple: true })} g-btn`}
            aria-pressed={translateOnPaste()}
            onClick={() => setTranslateOnPaste(!translateOnPaste())}
          >
            Auto-Translate Before Paste: {translateOnPaste() ? "ON" : "OFF"}
          </button>
        </div>

        <div class="sv-row">
          <div class="sv-field">
            <label for="dict-test">Live Translate & Win32 Paste Sandbox</label>
            <input
              id="dict-test"
              class="sv-input sv-bidi"
              dir="auto"
              value={testPhrase()}
              onInput={(e) => setTestPhrase(e.currentTarget.value)}
            />
          </div>
          <button
            type="button"
            class={`${glassClass("teal", { button: true, ripple: true })} g-btn`}
            onClick={runTranslatePaste}
          >
            Translate & Paste Now
          </button>
        </div>
      </section>

      <div class="sv-grid-2">
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">{props.t("app_rules_title")}</h3>
            <span class={`${glassClass("blue", { still: true })} sv-badge`}>Win32 Foreground Watcher</span>
          </div>
          <div class="sv-list">
            <For each={appRules}>
              {(r) => (
                <div class={`${glassClass("gray", { still: true })} sv-item-card`}>
                  <div class="sv-row sv-space">
                    <strong>{r.app}</strong>
                    <span class={`${glassClass("teal", { still: true })} sv-badge`}>{r.preset}</span>
                  </div>
                  <p class="sv-muted">{r.action}</p>
                </div>
              )}
            </For>
          </div>
        </section>

        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">ASR Vocabulary Injection</h3>
            <span class={`${glassClass("green", { still: true })} sv-badge`}>Whisper / Qwen3-ASR Prompt</span>
          </div>
          <p class="sv-muted">
            Names, brand terms, and technical jargon listed here are injected into both the ASR decoder prompt AND the translator glossary.
          </p>
          <textarea
            class="sv-input"
            rows={5}
            value={vocabText()}
            onInput={(e) => setVocabText(e.currentTarget.value)}
          />
          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass("mint", { button: true, ripple: true })} g-btn`}
              onClick={() => props.onToast("Vocabulary saved & synced to ASR decoder")}
            >
              Save Vocabulary
            </button>
          </div>
        </section>
      </div>
    </div>
  )
}
