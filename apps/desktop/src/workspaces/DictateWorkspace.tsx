import { createSignal, For, onCleanup, onMount } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import { daemon, type ActiveWindowInfo, type DictateStatus } from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
}

export function DictateWorkspace(props: Props) {
  const [hotkeyMode, setHotkeyMode] = createSignal<"hold" | "hold-mouse" | "tap">("hold")
  const [translateOnPaste, setTranslateOnPaste] = createSignal(true)
  const [targetLang, setTargetLang] = createSignal("en")
  const [vocabText, setVocabText] = createSignal("SeaVoice, Sea Glass, MuseTalk, LatentSync, OmniVoice, OpenCode")
  const [testPhrase, setTestPhrase] = createSignal("سلام، این متن قراره مستقیم در کرسر برنامه فعال پیست بشه.")
  const [activeWin, setActiveWin] = createSignal<ActiveWindowInfo | null>(null)
  const [dictStat, setDictStat] = createSignal<DictateStatus | null>(null)

  onMount(() => {
    const poll = async () => {
      const [info, dStat] = await Promise.all([daemon.activeApp(), daemon.dictateStatus()])
      if (info) setActiveWin(info)
      if (dStat) setDictStat(dStat)
    }
    void poll()
    void daemon.pipelineGet().then((cfg) => {
      if (cfg?.vocabulary) setVocabText(cfg.vocabulary)
    })
    const id = setInterval(poll, 2500)
    onCleanup(() => clearInterval(id))
  })

  const toggleGlobalHotkey = async () => {
    const modeChoice = hotkeyMode()
    const res = await daemon.dictateHotkeyToggle({
      mode: modeChoice === "tap" ? "tap" : "hold",
      middle_mouse: modeChoice === "hold-mouse",
    })
    if (res.ok && res.data) {
      const armed = Boolean(res.data.hotkey_armed)
      const st = await daemon.dictateStatus()
      if (st) setDictStat(st)
      props.onToast(
        armed
          ? `Global Win32 Dictate ARMED (${res.data.shortcut ?? "Hold Ctrl+Alt+Space"}) — App-Aware Rules active!`
          : "Global Win32 Dictate disarmed",
      )
    } else {
      props.onToast(res.data?.error ?? "Start SeaVoice daemon to arm global Win32 hotkey")
    }
  }

  const saveVocabularyToDaemon = async () => {
    const cur = await daemon.pipelineGet()
    if (!cur) {
      props.onToast("Start SeaVoice daemon to sync vocabulary to live ASR")
      return
    }
    const r = await daemon.pipelineSet({ ...cur, vocabulary: vocabText() })
    props.onToast(
      r.ok ? "Vocabulary synced live to ASR prompt & Translator glossary!" : "Failed to save vocabulary",
    )
  }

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
            <button
              type="button"
              class={`${glassClass(dictStat()?.hotkey_armed ? "green" : "mint", { button: true, ripple: true })} g-btn g-btn--sm`}
              aria-pressed={Boolean(dictStat()?.hotkey_armed)}
              onClick={toggleGlobalHotkey}
            >
              {dictStat()?.hotkey_armed
                ? `${props.t("dictate_armed")} · ${dictStat()?.shortcut ?? "Ctrl+Alt+Space"}`
                : props.t("dictate_arm_hotkey")}
            </button>
          </div>
        </div>

        <div class="sv-row">
          <div class="sv-field">
            <label for="dict-mode">{props.t("dictate_trigger_mode")}</label>
            <select
              id="dict-mode"
              class="sv-select"
              value={hotkeyMode()}
              onChange={(e) => setHotkeyMode(e.currentTarget.value as "hold" | "hold-mouse" | "tap")}
            >
              <option value="hold">Hold to Speak (Hold Ctrl+Alt+Space, Release to Paste)</option>
              <option value="hold-mouse">Hold Middle Mouse Button (Release to Paste)</option>
              <option value="tap">Tap to Start / Tap to Stop (Ctrl+Alt+Space)</option>
            </select>
          </div>
          <div class="sv-field">
            <label for="dict-target">{props.t("dictate_output_lang")}</label>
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
            <label for="dict-test">{props.t("dictate_sandbox")}</label>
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
            {props.t("dictate_paste_now")}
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
            <h3 class="sv-panel__title">{props.t("dictate_vocab_title")}</h3>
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
              onClick={saveVocabularyToDaemon}
            >
              {props.t("dictate_save_vocab")}
            </button>
          </div>
        </section>
      </div>
    </div>
  )
}
