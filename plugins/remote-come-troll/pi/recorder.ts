// Records what a Pi session does for Remote Come Troll. An error in here would stop Pi or land in
// the chat of the user, so every path catches it and stays silent. The settings window of the app
// shows the time of the last event, so a user can see that nothing arrives.
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { join } from "node:path";

const QUEUE_LIMIT = 200;
const PROGRAM_LIMIT_MS = 3000;
const SHUTDOWN_LIMIT_MS = 1000;

type Fields = Record<string, unknown>;

const isTool = (event: unknown) => event === "PreToolUse" || event === "PostToolUse";

/** The records go to the program one at a time, because the order of the events matters. */
class Queue {
  private waiting: Fields[] = [];
  private running: (() => void) | undefined;
  private whenEmpty: (() => void) | undefined;
  private hangs = false;

  add(record: Fields) {
    if (this.waiting.length >= QUEUE_LIMIT) this.dropOldestTool();
    this.waiting.push(record);
    this.next();
  }

  /** Resolve when every record is written, or stop the program at the time limit. */
  finish(): Promise<void> {
    // The end of the turn and of the session must arrive in the short time that is left.
    this.waiting = this.waiting.filter((record) => !isTool(record.hook_event_name));
    if (!this.running) return Promise.resolve();
    return new Promise((resolve) => {
      const giveUp = () => {
        this.waiting = [];
        this.running?.();
        resolve();
      };
      // The user should not wait for a program that already ran into its limit.
      const limit = setTimeout(giveUp, this.hangs ? 0 : SHUTDOWN_LIMIT_MS);
      this.whenEmpty = () => {
        clearTimeout(limit);
        resolve();
      };
    });
  }

  /** Only tools come in large numbers. A lost end of a turn would show a busy session forever. */
  private dropOldestTool() {
    const oldest = this.waiting.findIndex((record) => isTool(record.hook_event_name));
    if (oldest >= 0) this.waiting.splice(oldest, 1);
  }

  private next() {
    if (this.running) return;
    const record = this.waiting.shift();
    if (!record) return this.whenEmpty?.();
    this.running = start(record, (stopped) => {
      this.running = undefined;
      this.hangs = stopped;
      this.next();
    });
  }
}

/** Start the program for one record. The result stops it. `done` runs once, also after a failure. */
function start(record: Fields, done: (stopped: boolean) => void): () => void {
  let ended = false;
  let limit: ReturnType<typeof setTimeout> | undefined;
  const end = (stopped: boolean) => {
    if (ended) return;
    ended = true;
    clearTimeout(limit);
    done(stopped);
  };
  try {
    // A process group of its own: the end of the terminal must not stop the last record.
    const child = spawn(program(), ["hook", "pi"], {
      detached: true,
      env: { ...process.env, AGENT_HOOK_AGENT_PID: String(process.pid) },
      stdio: ["pipe", "ignore", "ignore"],
    });
    const stop = () => {
      child.kill("SIGKILL");
      end(true);
    };
    child.on("error", () => end(false));
    child.on("exit", () => end(false));
    child.stdin.on("error", () => {});
    child.stdin.end(JSON.stringify(record));
    child.unref();
    limit = setTimeout(stop, PROGRAM_LIMIT_MS);
    return stop;
  } catch {
    queueMicrotask(() => end(false));
    return () => end(false);
  }
}

function program(): string {
  return join(process.env.HOME ?? "", ".local/state/rc-troll/bin/rc-troll");
}

function textOf(content: any): string {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content.filter((part) => part?.type === "text").map((part) => part.text).join("\n");
}

/** Pi replaces `/skill:NAME words` with the whole skill and then the words. */
function titleOf(text: string): string {
  const skill = text.startsWith("<skill ") && /^<skill name="([^"]+)"[^>]*>[\s\S]*?\n<\/skill>\s*([\s\S]*)$/.exec(text);
  const title = skill ? `/skill:${skill[1]} ${skill[2].slice(0, 1000)}` : text.slice(0, 1000);
  // The console sends a picture as the path of a file, and nobody finds a session by that name.
  const named = title.replace(/\S*\/images\/paste-\w{20}\.(png|jpg)/g, "[Image]");
  return [...named.replace(/\s+/g, " ").trim()].slice(0, 200).join("");
}

function firstWords(session: any): string {
  const first = session.getEntries().find((entry: any) => entry.message?.role === "user" && textOf(entry.message.content).trim());
  return first ? titleOf(textOf(first.message.content)) : "";
}

export default function recorder(pi: any) {
  try {
    record(pi);
  } catch {
    // Pi exits when an extension fails to load.
  }
}

function record(pi: any) {
  // Pi can load a loose copy and the package. The first one answers, and the second one stays idle.
  let taken = false;
  pi.events.emit("rc-troll:recorder", () => { taken = true; });
  if (taken) return;
  pi.events.on("rc-troll:recorder", (claim: () => void) => claim());

  // Pi runs this function again for each session, so all of this belongs to one session.
  const queue = new Queue();
  let name = "";
  let firstText = "";
  let fileSeen = false;
  let dialogOpen = false;
  let answer: any;
  let compacts = false;

  const send = (event: string, ctx: any, fields: Fields = {}) => {
    if (!existsSync(program())) return;
    // A tool that runs beside an open dialog would end the call for the user.
    if (dialogOpen && isTool(event)) return;
    fileSeen ||= fileExists(ctx);
    queue.add({
      hook_event_name: event,
      session_id: ctx.sessionManager.getSessionId(),
      transcript_path: ctx.sessionManager.getSessionFile(),
      cwd: ctx.cwd,
      session_title: name || firstText || undefined,
      model: ctx.model?.id,
      ...fields,
    });
  };
  /** Only a session in the terminal counts. A tool can start a child `pi` in another mode. */
  const on = (event: string, handler: (event: any, ctx: any) => unknown) => {
    pi.on(event, async (data: any, ctx: any) => {
      try {
        if (ctx.mode === "tui") await handler(data, ctx);
      } catch {
        // Pi would print the error into the chat of the user.
      }
    });
  };
  const fileExists = (ctx: any) => existsSync(ctx.sessionManager.getSessionFile() ?? "");

  on("session_start", (event, ctx) => {
    name = titleOf(ctx.sessionManager.getSessionName() ?? "");
    firstText = firstWords(ctx.sessionManager);
    send("SessionStart", ctx, { source: event.reason });
  });
  on("session_info_changed", (event, ctx) => {
    name = titleOf(event.name ?? "");
    send("SessionUpdate", ctx);
  });
  on("before_agent_start", (event) => {
    if ((event.messageType ?? "user") === "user") firstText ||= titleOf(event.prompt ?? "");
  });
  on("agent_start", (_event, ctx) => {
    answer = undefined;
    send("UserPromptSubmit", ctx);
  });
  // Pi 1.11 makes the session file before the first answer, and 0.84 after it.
  const announceFile = (_event: any, ctx: any) => {
    if (!fileSeen && fileExists(ctx)) send("SessionUpdate", ctx);
  };
  on("message_start", announceFile);
  on("turn_end", announceFile);
  on("message_end", (event, ctx) => {
    if (event.message?.role !== "assistant") return;
    compacts = false;
    // Pi 0.84 calls an Escape during a tool an error. Only the signal tells that the user stopped it.
    answer = ctx.signal?.aborted ? { ...event.message, stopReason: "aborted" } : event.message;
  });
  on("tool_call", (event, ctx) => send("PreToolUse", ctx, { tool_name: event.toolName }));
  on("tool_result", (event, ctx) => send("PostToolUse", ctx, { tool_name: event.toolName }));
  // Before Pi 1.11 waits for a new try, it takes the broken reply out of the context. If nothing
  // comes after that, the user ended the wait. A full context leaves the same row, but there Pi
  // compacts and does not wait.
  const waitEnded = (ctx: any) => !compacts && ctx.sessionManager.getEntries().at(-1)?.type === "context_edit";
  on("agent_settled", (_event, ctx) => {
    const ends: Record<string, string> = { aborted: "Interrupt", error: "StopFailure" };
    const end = answer?.stopReason === "error" && waitEnded(ctx) ? "aborted" : answer?.stopReason;
    const text = textOf(answer?.content) || answer?.errorMessage;
    send(ends[end] ?? "Stop", ctx, { last_assistant_message: text?.slice(0, 1000) });
  });

  on("session_before_compact", (_event, ctx) => {
    compacts = true;
    send("PreToolUse", ctx, { tool_name: "compact" });
  });
  // Any other reason belongs to a run that goes on, and `agent_settled` ends it.
  on("session_compact", (event, ctx) => {
    if (event.reason === "manual") send("SessionStart", ctx, { source: "compact" });
  });
  on("session_compact_failed", (event, ctx) => {
    if (event.reason === "manual") send("Interrupt", ctx);
  });

  // An extension can keep a window of its own open for the whole session, so `custom` says nothing.
  on("ui_prompt_start", (event, ctx) => {
    if (event.kind === "custom") return;
    dialogOpen = true;
    send("Notification", ctx, { notification_type: "dialog_open" });
  });
  on("ui_prompt_end", (_event, ctx) => {
    if (!dialogOpen) return;
    dialogOpen = false;
    // No run follows a dialog of a command, so nothing else would say that the session is free.
    if (ctx.isIdle()) send("SessionStart", ctx, { source: "dialog" });
    else send("PostToolUse", ctx);
  });

  on("session_shutdown", (event, ctx) => {
    if (event.reason !== "reload") send("SessionEnd", ctx);
    return queue.finish();
  });
}
