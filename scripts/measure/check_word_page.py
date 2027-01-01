"""Offline browser exercise for a generated listen.html. No real audio graph.

Use a trusted page and an installed Chromium headless shell. Stub the output
before any page script, disable networking, mute the browser and use synthetic
answers. Nothing is sent to the workstation or to an audio device.
"""
import argparse
import json
from pathlib import Path
import tempfile

from playwright.sync_api import sync_playwright


OUTPUT = """
window.starts = 0;
window.sinks = 0;
window.delayStart = false;
window.stub = null;
window.AudioContext = class {
  constructor() { this.state = "running"; window.stub = this; }
  close() { this.state = "closed"; return Promise.resolve(); }
  resume() {
    if (window.delayStart) return new Promise(resolve => { window.release = resolve; });
    return Promise.resolve();
  }
  createBuffer(channels, n, rate) {
    if (channels !== 1 || rate !== 48000) throw Error("wrong recording format");
    const values = new Float32Array(n);
    return {getChannelData: () => values};
  }
  createBufferSource() {
    return {
      connect() {},
      disconnect() { window.sinks--; },
      stop() { window.stopped = true; },
      start() {
        if (window.sinks !== 0 || !this.buffer.getChannelData().some(x => x !== 0))
          throw Error("overlap or no samples");
        const pcm = this.buffer.getChannelData(0);
        const encoded = btoa(Array.from(new Uint8Array(Int16Array.from(pcm, x => x*32768).buffer),
                                         v => String.fromCharCode(v)).join(""));
        if (encoded !== clips[answers.length].pcm) throw Error("wrong recording played");
        window.starts++;
        window.sinks++;
        window.finish = this.onended;
      }
    };
  }
};
"""


def exercise(browser, html, width, height, shots):
    context = browser.new_context(offline=True, accept_downloads=True, device_scale_factor=2,
                                  viewport=dict(width=width, height=height))
    page = context.new_page()
    page.set_default_timeout(3500)
    faults = []
    page.on("pageerror", lambda e: faults.append(str(e)))
    page.on("console", lambda m: faults.append(m.text) if m.type == "error" else None)
    page.on("request", lambda r: faults.append(r.url) if not r.url.startswith(("file:", "blob:")) else None)
    page.add_init_script(OUTPUT)
    page.goto(html.resolve().as_uri())
    count = page.evaluate("size")
    assert page.evaluate("stub === null")
    assert page.is_disabled("#keep") and page.is_disabled("#words")

    def inspect(label):
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        assert not faults, faults
        if shots:
            page.screenshot(path=shots / f"{label}-{width}.png", full_page=True)

    def download():
        with page.expect_download() as event:
            page.click("#save")
        return json.loads(event.value.path().read_text(encoding="utf-8"))

    inspect("ready")
    # Stop a still-resuming context, then let its promise settle.
    page.evaluate("delayStart = true")
    page.click("#play")
    page.keyboard.press("Escape")
    page.evaluate("delayStart = false; release()")
    assert page.evaluate("starts === 0 && sinks === 0"), "late resume played after stop"
    assert page.is_disabled("#keep")
    page.click("#play")
    page.evaluate("window.stale = finish; Object.defineProperty(document, 'hidden', {value:true,configurable:true});"
                  "document.dispatchEvent(new Event('visibilitychange')); delete document.hidden")
    assert page.evaluate("stopped && sinks === 0")
    page.click("#play")
    page.evaluate("stale()")
    assert page.is_disabled("#keep"), "prior end callback unlocked current answer"
    page.click("#play")
    assert page.evaluate("sinks === 0")
    inspect("interrupted")

    for i in range(count):
        page.click("#play")
        assert page.evaluate("sinks === 1")
        assert page.is_disabled("#keep") and page.is_disabled("#words")
        page.evaluate("finish()")
        assert page.is_enabled("#keep")
        if i == 0:
            assert page.inner_text("#play") == "No audio?", "a silent route could become a word miss"
            page.click("#play")
            assert page.is_disabled("#keep") and page.evaluate("sinks === 0")
            page.click("#play")
            page.evaluate("finish()")
        if i == 0:
            page.fill("#words", "A test & <text>")
            inspect("answer")
        if i == 1:
            page.check("#familiar")
        page.click("#keep")
        assert page.evaluate("sinks === 0")
    inspect("locked")
    assert not page.is_visible("#reveal")
    assert page.evaluate("stub.state === 'closed'")
    first = download()
    assert len(first["answers"]) == count
    assert first["answers"][0]["words"] == "A test & <text>"
    assert first["answers"][0]["interrupted"]
    assert first["answers"][1]["familiar"] and first["answers"][1]["words"] == ""
    if page.evaluate("firstOnly"):
        assert count == 8 and page.is_hidden("#more") and page.is_hidden("#privateHint")
        assert [a["id"] for a in first["answers"]] == page.evaluate("clips.map(c => c.id)")
        context.close()
        return
    page.click("#more")
    assert page.is_hidden("#known") and page.input_value("#words") == ""
    inspect("repeat")
    for _ in range(count):
        page.click("#play")
        page.evaluate("finish()")
        page.click("#keep")
    assert page.is_hidden("#more")
    assert page.evaluate("stub.state === 'closed'")
    assert page.evaluate("sinks === 0 && starts === 2 * size + 3")
    both = download()
    assert set(both) == {"session", "answers"}
    assert len(both["answers"]) == count * 2
    assert first["answers"] == both["answers"][:count]
    assert all(set(a) == {"words", "familiar", "interrupted", "id"} for a in both["answers"])
    assert [a["id"] for a in both["answers"]] == page.evaluate("clips.map(c => c.id)")
    inspect("complete")
    assert page.is_visible("#reveal"), "no way to see the settings after both rounds"
    key = json.loads((html.parent / "private/key.json").read_text(encoding="utf-8"))
    assert key["session"] == first["session"]

    def select(data):
        page.set_input_files("#key", dict(name="key.json", mimeType="application/json",
                                          buffer=json.dumps(data).encode()))

    select(dict(key, session="another-session"))
    page.wait_for_selector("#issue:not(:empty)")
    assert page.is_hidden("#review"), "wrong key revealed a comparison"
    page.evaluate("document.querySelector('#issue').textContent = ''")
    select(dict(key, trials=key["trials"][::-1]))
    page.wait_for_selector("#issue:not(:empty)")
    assert page.is_hidden("#review"), "wrong clip order gave a false result"
    with page.expect_file_chooser() as picker:
        page.click("#reveal")
    picker.value.set_files(html.parent / "private/key.json")
    page.wait_for_selector("#review article")
    assert page.locator("#review article").count() == count
    labels = page.locator("#review strong").all_text_contents()
    expected = [key["settings"][t["condition"]] for t in key["trials"]]
    assert labels == [s for pair in zip(expected[:count], expected[count:]) for s in pair]
    assert "A test & <text>" in page.inner_text("#review")
    assert not page.locator("#review text").count()
    assert page.inner_text("#issue") == ""
    inspect("review")
    context.close()


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("html", type=Path)
    cli.add_argument("--shell", required=True, type=Path)
    cli.add_argument("--shots", type=Path)
    args = cli.parse_args()
    if args.shots:
        args.shots.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory() as tmp, sync_playwright() as driver:
        browser = driver.chromium.launch(executable_path=args.shell, headless=True,
                                          downloads_path=tmp,
                                          args=["--mute-audio", "--disable-audio-output",
                                                "--disable-background-networking"])
        try:
            for width, height in ((1090, 740), (390, 844), (320, 640)):
                exercise(browser, args.html, width, height, args.shots)
        finally:
            browser.close()


if __name__ == "__main__":
    main()
