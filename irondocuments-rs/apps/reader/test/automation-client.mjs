// SPDX-License-Identifier: AGPL-3.0-or-later
// Launching and driving `irondoc-reader --automation`, and the rules a suite
// follows around it. The protocol is in docs/implementation/GUI_AUTOMATION.md.

import { execFileSync, spawn } from "node:child_process";
import { existsSync, readdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

export const READER = resolve(dirname(fileURLToPath(import.meta.url)), "..");
export const WORKSPACE = resolve(READER, "..", "..");

function newest(path) {
  const stat = statSync(path);
  if (!stat.isDirectory()) return { path, time: stat.mtimeMs };
  return readdirSync(path)
    .map((name) => newest(join(path, name)))
    .reduce((a, b) => (b.time > a.time ? b : a), { path, time: 0 });
}

/** The release executable, refused (exit 2) when missing or older than its sources. */
export function releaseExe() {
  const metadata = JSON.parse(
    execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], { cwd: READER, maxBuffer: 1 << 26 }),
  );
  const name = process.platform === "win32" ? "irondoc-reader.exe" : "irondoc-reader";
  const exe = join(metadata.target_directory, "release", name);
  const build = "build it with: cargo build --release --bin irondoc-reader";
  if (!existsSync(exe)) refuse(`no release executable at ${exe}; ${build}`);
  const sources = [join(WORKSPACE, "src"), join(WORKSPACE, "Cargo.toml"), join(READER, "src"), join(READER, "Cargo.toml")];
  const built = statSync(exe).mtimeMs;
  const later = sources.map(newest).find((source) => source.time > built);
  if (later) refuse(`${exe} is older than ${later.path}; ${build}`);
  return exe;
}

export function refuse(why) {
  console.error(why);
  process.exit(2);
}

/** Start a window on `files`. Each request resolves with the reply to its id. */
export async function launch(exe, files = []) {
  const child = spawn(exe, ["--automation", ...files], { stdio: ["pipe", "pipe", "inherit"] });
  const pending = new Map();
  let next = 0;
  let exited = false;
  createInterface({ input: child.stdout }).on("line", (line) => {
    let reply;
    try {
      reply = JSON.parse(line);
    } catch {
      return;
    }
    pending.get(reply.id)?.resolve(reply);
    pending.delete(reply.id);
  });
  const closed = new Promise((done) =>
    child.on("exit", (code) => {
      exited = true;
      for (const waiting of pending.values()) waiting.reject(new Error(`the window exited (${code})`));
      pending.clear();
      done(code);
    }),
  );

  const send = (op, fields = {}) =>
    new Promise((resolveReply, reject) => {
      if (exited) return reject(new Error("the window has exited"));
      const id = ++next;
      const timer = setTimeout(() => reject(new Error(`no reply to ${op} in 90 seconds`)), 90_000);
      pending.set(id, {
        resolve: (reply) => (clearTimeout(timer), resolveReply(reply)),
        reject: (error) => (clearTimeout(timer), reject(error)),
      });
      child.stdin.write(JSON.stringify({ id, op, ...fields }) + "\n");
    });

  /** Wait until no tab is working and the predicate holds; throws with the state. */
  const until = async (fields = {}) => {
    const reply = await send("wait", fields);
    if (reply.error) throw new Error(`${reply.error}: ${JSON.stringify(fields)} in ${JSON.stringify(reply.state)}`);
    return reply;
  };

  const close = async () => {
    if (!exited) child.stdin.end();
    // Exit takes several seconds on a busy machine; only a hang is killed.
    const timer = setTimeout(() => child.kill(), 60_000);
    const code = await closed;
    clearTimeout(timer);
    return code;
  };

  await until();
  return { send, until, close, pid: child.pid };
}

/** Save the window's client area as a PNG. Windows only; false elsewhere. */
export function screenshot(pid, path) {
  if (process.platform !== "win32") return false;
  const script = `
Add-Type -AssemblyName System.Drawing
Add-Type -Namespace Shot -Name Native -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
[DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
[DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr window, out RECT rect);
public struct RECT { public int Left, Top, Right, Bottom; }
'@
[void][Shot.Native]::SetProcessDPIAware()
$window = (Get-Process -Id ${Number(pid)}).MainWindowHandle
$rect = New-Object Shot.Native+RECT
[void][Shot.Native]::GetClientRect($window, [ref]$rect)
$image = New-Object System.Drawing.Bitmap $rect.Right, $rect.Bottom
$graphics = [System.Drawing.Graphics]::FromImage($image)
$dc = $graphics.GetHdc()
[void][Shot.Native]::PrintWindow($window, $dc, 3)
$graphics.ReleaseHdc($dc)
$image.Save($env:SHOT_PATH)
`;
  execFileSync("pwsh", ["-NoProfile", "-EncodedCommand", Buffer.from(script, "utf16le").toString("base64")], {
    env: { ...process.env, SHOT_PATH: resolve(path) },
    stdio: ["ignore", "ignore", "inherit"],
  });
  return true;
}
