# Driving the reader window for tests

`irondoc-reader --automation [files]` reads one JSON request per line on stdin
and writes one JSON response per line on stdout. Each response repeats the
request's `id`. The implementation is `apps/reader/src/desktop_automation.rs`.

```text
> {"id":1,"op":"wait"}
> {"id":2,"op":"click","control":"SidePanel(Slides)"}
< {"id":2,"sent":"SidePanel(Slides)","status":"..."}
```

| `op` | Fields | Answer |
| --- | --- | --- |
| `state` | | status, tabs, pane, side panel, workspace, ribbon, page, zoom, selected block, sheet and cell, busy |
| `controls` | | each drawn control: name, `rect`, `enabled`, `disabled_reason` |
| `click` | `control`, or `x` and `y` | the message the click sent, and the status line |
| `key` | `key` (`"a"`, `"Enter"`, `"F5"`), `modifiers` (`ctrl`, `shift`, `alt`) | as above |
| `type` | `text` | as above |
| `scroll` | `x`, `y`, `dy` | the message sent |
| `action` | `action`, `params` | the result of the same call an agent makes |
| `dialog` | `path` | queues the answer to the next file dialog |
| `wait` | | `state`, once no tab is working |
| `events` | | recent input, from the window or from automation, and what each became |
| `quit` | | closes the window; so does the end of stdin |

A control is named by the message it sends. A click by name aims at the
control's centre and is refused if another control covers it.

## What it proves, and what it does not

Clicks, keys, text and scrolls enter at `handle_event`, and run the real
background worker, so everything from there down is the code a person runs. The
operating system, `egui` and Dewey's translation of their events sit above that
point and are **not** exercised. To check those, use the mouse and read
`events`: an entry with `"source":"window"` shows what arrived.

## Rules

- Off unless `--automation` is given. There is no socket or pipe name: only the
  process that started the window can send requests.
- It acts as the person at the window, so it can accept proposals. It is a test
  hook, not how agents edit; they use actions, the CLI or MCP.
- File dialogs never open: queue a path with `dialog`, or the dialog is
  cancelled. The recovery store is not used.
- Requests are handled one per tick, between frames. A window the system has
  stopped redrawing, such as a minimised one, may not answer until restored.
- Saves write real files. Open copies.

## In headless tests

`App::automate` answers the same requests without a window.
`every_enabled_control_does_something_when_clicked` uses it to click each
enabled control for no document, a document, a workbook and a deck.
