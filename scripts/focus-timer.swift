#!/usr/bin/env swift

import AppKit
import Foundation

// A floating focus timer that counts up, drawn on top of every window.
//
//   focus-timer.swift toggle   start it, or close it if it is already running
//   focus-timer.swift start    show the timer (does nothing if already running)
//   focus-timer.swift stop     close the timer
//   focus-timer.swift run      (internal) the overlay process itself

private let timerLabel = "focus-timer"
private let pidPath = NSTemporaryDirectory() + "\(timerLabel)-\(getuid()).pid"
private let scriptPath = URL(fileURLWithPath: CommandLine.arguments[0])
  .standardizedFileURL.path

// MARK: - Process control

private func runningPid() -> pid_t? {
  guard let raw = try? String(contentsOfFile: pidPath, encoding: .utf8),
    let pid = pid_t(raw.trimmingCharacters(in: .whitespacesAndNewlines)),
    pid > 0,
    kill(pid, 0) == 0 || errno == EPERM
  else {
    return nil
  }

  return pid
}

private func start() {
  guard runningPid() == nil else { return }

  let process = Process()
  process.executableURL = URL(fileURLWithPath: "/usr/bin/swift")
  process.arguments = [scriptPath, "run"]
  process.standardInput = FileHandle.nullDevice
  process.standardOutput = FileHandle.nullDevice
  process.standardError = FileHandle.nullDevice

  do {
    try process.run()
  } catch {
    let message = "\(timerLabel): could not launch overlay: \(error)\n"
    FileHandle.standardError.write(Data(message.utf8))
  }
}

private func stop() {
  if let pid = runningPid() {
    kill(pid, SIGTERM)

    let deadline = Date().addingTimeInterval(2)
    while Date() < deadline, kill(pid, 0) == 0 {
      usleep(20_000)
    }

    if kill(pid, 0) == 0 {
      kill(pid, SIGKILL)
    }
  }

  try? FileManager.default.removeItem(atPath: pidPath)
}

// MARK: - Overlay

private struct TimerPanel {
  let panel: NSPanel
  let label: NSTextField
  let screen: NSScreen
  let font: NSFont
  let shadow: NSShadow
}

private final class Overlay {
  private var panels: [TimerPanel] = []
  private var ticker: Timer?
  private let startedAt = Date()

  func show() {
    rebuildPanels()

    NotificationCenter.default.addObserver(
      forName: NSApplication.didChangeScreenParametersNotification,
      object: nil,
      queue: .main
    ) { [weak self] _ in
      self?.rebuildPanels()
    }

    let timer = Timer(timeInterval: 0.2, repeats: true) { [weak self] _ in
      self?.refreshText()
    }
    RunLoop.main.add(timer, forMode: .common)
    ticker = timer
  }

  private func rebuildPanels() {
    for entry in panels {
      entry.panel.orderOut(nil)
      entry.panel.close()
    }

    panels = NSScreen.screens.map(makePanel)

    for entry in panels {
      entry.panel.alphaValue = 0
      entry.panel.orderFrontRegardless()
      NSAnimationContext.runAnimationGroup { context in
        context.duration = 0.2
        entry.panel.animator().alphaValue = 1
      }
    }

    refreshText()
  }

  private func makePanel(for screen: NSScreen) -> TimerPanel {
    let fontSize = min(max(screen.visibleFrame.height * 0.12, 64), 168)
    let font = NSFont.monospacedDigitSystemFont(ofSize: fontSize, weight: .semibold)

    let shadow = NSShadow()
    shadow.shadowColor = NSColor.black.withAlphaComponent(0.6)
    shadow.shadowBlurRadius = fontSize * 0.22
    shadow.shadowOffset = NSSize(width: 0, height: -fontSize * 0.02)

    let label = NSTextField(labelWithString: "00:00")
    label.attributedStringValue = NSAttributedString(
      string: "00:00",
      attributes: [
        .font: font,
        .foregroundColor: NSColor.white,
        .shadow: shadow,
      ]
    )
    label.alignment = .center
    label.isBezeled = false
    label.isEditable = false
    label.drawsBackground = false
    label.translatesAutoresizingMaskIntoConstraints = true

    let panel = NSPanel(
      contentRect: .zero,
      styleMask: [.borderless, .nonactivatingPanel],
      backing: .buffered,
      defer: false
    )
    panel.isOpaque = false
    panel.backgroundColor = .clear
    panel.hasShadow = false
    panel.level = .screenSaver
    panel.ignoresMouseEvents = true
    panel.hidesOnDeactivate = false
    panel.isMovable = false
    panel.isReleasedWhenClosed = false
    panel.animationBehavior = .none
    panel.collectionBehavior = [
      .canJoinAllSpaces,
      .fullScreenAuxiliary,
      .stationary,
      .ignoresCycle,
    ]

    let container = NSView()
    container.addSubview(label)
    panel.contentView = container

    let entry = TimerPanel(
      panel: panel,
      label: label,
      screen: screen,
      font: font,
      shadow: shadow
    )
    layout(entry)
    return entry
  }

  private func refreshText() {
    let text = formattedDuration(Date().timeIntervalSince(startedAt))

    for entry in panels {
      if entry.label.stringValue != text {
        entry.label.attributedStringValue = NSAttributedString(
          string: text,
          attributes: [
            .font: entry.font,
            .foregroundColor: NSColor.white,
            .shadow: entry.shadow,
          ]
        )
        layout(entry)
      }
    }
  }

  private func layout(_ entry: TimerPanel) {
    let textSize = entry.label.intrinsicContentSize
    let paddingX = entry.font.pointSize * 0.45
    let paddingY = entry.font.pointSize * 0.3
    let size = NSSize(
      width: ceil(textSize.width + paddingX * 2),
      height: ceil(textSize.height + paddingY * 2)
    )

    let visible = entry.screen.visibleFrame
    let origin = NSPoint(
      x: visible.maxX - size.width - 24,
      y: visible.maxY - size.height - 24
    )
    let frame = NSRect(origin: origin, size: size)

    entry.panel.setFrame(frame, display: true)
    entry.panel.contentView?.frame = NSRect(origin: .zero, size: size)
    entry.label.frame = NSRect(origin: .zero, size: size)
  }

  private func formattedDuration(_ elapsed: TimeInterval) -> String {
    let total = max(0, Int(elapsed))
    let hours = total / 3600
    let minutes = (total % 3600) / 60
    let seconds = total % 60

    if hours > 0 {
      return String(format: "%d:%02d:%02d", hours, minutes, seconds)
    }

    return String(format: "%02d:%02d", minutes, seconds)
  }
}

// MARK: - Main

private func runOverlay() -> Never {
  // Never run two overlays at once.
  if let pid = runningPid(), pid != getpid() {
    exit(0)
  }

  do {
    try "\(getpid())\n".write(toFile: pidPath, atomically: true, encoding: .utf8)
  } catch {
    let message = "\(timerLabel): could not write pid file: \(error)\n"
    FileHandle.standardError.write(Data(message.utf8))
    exit(1)
  }

  atexit {
    if runningPid() == getpid() {
      try? FileManager.default.removeItem(atPath: pidPath)
    }
  }

  // Detached from the shortcut's shell, so only an explicit stop closes us.
  signal(SIGHUP, SIG_IGN)
  signal(SIGTERM, SIG_IGN)
  signal(SIGINT, SIG_IGN)

  let app = NSApplication.shared
  app.setActivationPolicy(.accessory)

  let overlay = Overlay()
  overlay.show()

  let signals = [SIGTERM, SIGINT].map { number -> DispatchSourceSignal in
    let source = DispatchSource.makeSignalSource(signal: number, queue: .main)
    source.setEventHandler {
      NSApp.terminate(nil)
    }
    source.resume()
    return source
  }

  withExtendedLifetime((overlay, signals)) {
    app.run()
  }

  exit(0)
}

switch CommandLine.arguments.dropFirst().first ?? "toggle" {
case "start":
  start()
case "stop":
  stop()
case "toggle":
  if runningPid() == nil {
    start()
  } else {
    stop()
  }
case "run":
  runOverlay()
default:
  let usage = """
    usage: \(timerLabel) <start|stop|toggle>

    """
  FileHandle.standardError.write(Data(usage.utf8))
  exit(64)
}
