import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, it } from "node:test";

describe("Codex Wallpaper manager integration", () => {
  it("exposes a dedicated route and all persisted controls", async () => {
    const source = await readFile(new URL("./App.tsx", import.meta.url), "utf8");

    assert.match(source, /id: "wallpaper", label: "Codex Wallpaper"/);
    assert.match(source, /codexWallpaperProjectPath/);
    assert.match(source, /codexWallpaperEnginePath/);
    assert.match(source, /codexWallpaperHostOpacity/);
    assert.match(source, /codexWallpaperBrightness/);
  });

  it("uses the Tauri lifecycle commands instead of launching a bundled helper", async () => {
    const source = await readFile(new URL("./App.tsx", import.meta.url), "utf8");

    assert.match(source, /call<CodexWallpaperResult>\("start_codex_wallpaper"/);
    assert.match(source, /call<CodexWallpaperResult>\("stop_codex_wallpaper"/);
    assert.match(source, /call<CodexWallpaperResult>\("codex_wallpaper_status"/);
    assert.doesNotMatch(source, /we-codex-bg\.exe/);
  });
});
