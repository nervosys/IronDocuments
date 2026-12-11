// SPDX-License-Identifier: AGPL-3.0-or-later
import UIKit
import UniformTypeIdentifiers

// Office Light and Office Dark from the shared reader design palette.
enum ReaderPalette {
    static let window = color(0xF4F5F7, 0x16181D)
    static let canvas = color(0xE4E7EC, 0x101216)
    static let text = color(0x1A1F28, 0xE6E9EF)
    static let muted = color(0x5B6573, 0xA3ACBA)
    static let accent = color(0x2563EB, 0x7AAEFF)

    private static func color(_ light: UInt32, _ dark: UInt32) -> UIColor {
        UIColor { traits in
            let rgb = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: CGFloat((rgb >> 16) & 0xff) / 255,
                           green: CGFloat((rgb >> 8) & 0xff) / 255,
                           blue: CGFloat(rgb & 0xff) / 255,
                           alpha: 1)
        }
    }
}

/// The iOS shell.
///
/// Built in code rather than storyboards so the whole platform surface reads in
/// one file. Every control calls `Reader.execute` with the same action names the
/// desktop app, the web shell, Android and any agent use — this class
/// implements no document logic of its own.
final class ViewController: UIViewController {

    private let page = PageView()
    private let status = UILabel()
    private let search = UITextField()

    /// The page on screen, 1-based. The runtime has no read-only "current page"
    /// query, and asking `goto_page` for page 1 to learn it *moves* there, which
    /// pinned every turn to page 2 or 1 (found and fixed on Android first). So
    /// the page is tracked here and resynced from what `goto_page` answers,
    /// since it clamps to the document.
    private var currentPage = 1

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = ReaderPalette.window
        view.tintColor = ReaderPalette.accent

        let controls = UIStackView(arrangedSubviews: [
            button("Open", #selector(pickDocument)),
            button("‹", #selector(previousPage), label: "Previous page"),
            button("›", #selector(nextPage), label: "Next page"),
            button("−", #selector(zoomOut), label: "Zoom out"),
            button("+", #selector(zoomIn), label: "Zoom in"),
        ])
        controls.distribution = .fillEqually
        controls.spacing = 4

        search.attributedPlaceholder = NSAttributedString(
            string: "Search…", attributes: [.foregroundColor: ReaderPalette.muted])
        search.accessibilityLabel = "Search document"
        search.textColor = ReaderPalette.text
        search.borderStyle = .roundedRect
        search.returnKeyType = .search
        search.delegate = self

        let searchRow = UIStackView(arrangedSubviews: [search, button("Save", #selector(save)), button("Recover", #selector(recover))])
        searchRow.spacing = 8

        status.text = "Open a document to begin."
        do {
            let base = try FileManager.default.url(for: .applicationSupportDirectory,
                in: .userDomainMask, appropriateFor: nil, create: true)
            var device = base.appendingPathComponent("IronDocuments/device", isDirectory: true)
            try FileManager.default.createDirectory(at: device, withIntermediateDirectories: true)
            var excluded = URLResourceValues()
            excluded.isExcludedFromBackup = true
            try device.setResourceValues(excluded)
            if let error = Reader.configureReplica(device)["error"] as? String {
                status.text = "Editing unavailable: \(error)"
            }
            let recovery = Reader.configureRecovery(base.appendingPathComponent("IronDocuments/recovery", isDirectory: true))
            if let error = recovery["error"] as? String { status.text = "Recovery unavailable: \(error)" }
            else if let entries = recovery["recoveries"] as? [[String: Any]], !entries.isEmpty {
                status.text = "\(entries.count) recovery checkpoint(s) available. Tap Recover."
            }
        } catch { status.text = "Recovery unavailable: \(error.localizedDescription)" }

        status.font = .preferredFont(forTextStyle: .footnote)
        status.textColor = ReaderPalette.muted
        status.adjustsFontSizeToFitWidth = true

        page.onSwipePage = { [weak self] delta in self?.turn(delta) }
        page.onNoGeometry = { [weak self] in
            self?.status.text = "This format carries no page geometry."
        }

        let root = UIStackView(arrangedSubviews: [controls, searchRow, page, status])
        root.axis = .vertical
        root.spacing = 8
        root.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(root)

        // The safe area is what keeps the controls clear of the notch and the
        // home indicator — the iOS counterpart of Android's window insets, and
        // the same class of bug if it is forgotten.
        let guides = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            root.topAnchor.constraint(equalTo: guides.topAnchor, constant: 8),
            root.leadingAnchor.constraint(equalTo: guides.leadingAnchor, constant: 8),
            root.trailingAnchor.constraint(equalTo: guides.trailingAnchor, constant: -8),
            root.bottomAnchor.constraint(equalTo: guides.bottomAnchor, constant: -8),
        ])
    }

    private func button(_ title: String, _ action: Selector, label: String? = nil) -> UIButton {
        let button = UIButton(type: .system)
        button.setTitle(title, for: .normal)
        button.accessibilityLabel = label ?? title
        button.addTarget(self, action: action, for: .touchUpInside)
        return button
    }

    /// The document picker, not a path: iOS sandboxes the filesystem, which is
    /// exactly why the core opens from bytes.
    @objc private func pickDocument() {
        guard !Reader.isDirty else { status.text = "Save current changes before opening another document."; return }
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.data])
        picker.delegate = self
        present(picker, animated: !UIAccessibility.isReduceMotionEnabled)
    }

    @objc private func nextPage() { turn(1) }
    @objc private func previousPage() { turn(-1) }
    @objc private func zoomIn() { page.zoom = min(page.zoom * 1.25, 8) }
    @objc private func zoomOut() { page.zoom = max(page.zoom / 1.25, 0.1) }

    private func turn(_ delta: Int) {
        let target = max(currentPage + delta, 1)
        currentPage = Reader.execute("goto_page", ["page": target])["page"] as? Int ?? currentPage
        page.setNeedsDisplay()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        showRecoveryError()
    }

    func showRecoveryError() {
        if let error = Reader.execute("recovery_status")["error"] as? String {
            status.text = "\(status.text ?? "") — Recovery unavailable: \(error)"
        }
    }

    @objc private func recover() {
        let result = Reader.execute("list_recoveries")
        if let error = result["error"] as? String { status.text = error; return }
        guard let records = result["recoveries"] as? [[String: Any]], !records.isEmpty else {
            status.text = "No recovery checkpoints available."; return
        }
        let choices = UIAlertController(title: "Recovery checkpoints", message: nil, preferredStyle: .actionSheet)
        for record in records {
            guard let id = record["id"] as? String else { continue }
            let title = record["title"] as? String ?? "Untitled"
            let updated = (record["updated"] as? NSNumber)?.doubleValue ?? 0
            let label = "\(title) — \(Date(timeIntervalSince1970: updated / 1000).description) (\(id.prefix(8)))"
            choices.addAction(UIAlertAction(title: label, style: .default) { [weak self] _ in
                let review = UIAlertController(title: title, message: "Restore unsaved work or discard this checkpoint?", preferredStyle: .alert)
                review.addAction(UIAlertAction(title: "Restore", style: .default) { _ in
                    let restored = Reader.execute("restore_checkpoint", ["id": id])
                    self?.status.text = restored["error"] as? String ?? "Restored as unsaved work."
                    self?.showRecoveryError()
                    self?.page.setNeedsDisplay()
                })
                review.addAction(UIAlertAction(title: "Discard checkpoint", style: .destructive) { _ in
                    let discarded = Reader.execute("discard_checkpoint", ["id": id])
                    self?.status.text = discarded["error"] as? String ?? "Checkpoint discarded; open contents unchanged."
                })
                review.addAction(UIAlertAction(title: "Cancel", style: .cancel))
                self?.present(review, animated: !UIAccessibility.isReduceMotionEnabled)
            })
        }
        choices.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        choices.popoverPresentationController?.sourceView = view
        choices.popoverPresentationController?.sourceRect = view.bounds
        present(choices, animated: !UIAccessibility.isReduceMotionEnabled)
    }

    @objc private func save() {
        var delivery: Reader.SaveDelivery?
        do {
            let prepared = try Reader.prepareSave()
            delivery = prepared
            let directory = try FileManager.default.url(for: .documentDirectory,
                in: .userDomainMask, appropriateFor: nil, create: true)
            let url = directory.appendingPathComponent("document-\(UUID().uuidString).adf")
            try prepared.bytes.write(to: url, options: .atomic)
            let acknowledgement = Reader.execute("acknowledge_save", ["token": prepared.token])
            status.text = acknowledgement["error"] != nil
                ? "Saved local copy; newer edits remain unsaved."
                : "Saved \(prepared.bytes.count) bytes to app documents."
            let share = UIActivityViewController(activityItems: [url], applicationActivities: nil)
            share.popoverPresentationController?.sourceView = view
            share.popoverPresentationController?.sourceRect = view.bounds
            showRecoveryError()
            present(share, animated: !UIAccessibility.isReduceMotionEnabled)
        } catch {
            if let prepared = delivery { Reader.execute("cancel_save", ["token": prepared.token]) }
            status.text = "Could not save: \(error.localizedDescription)"
        }
    }
}

extension ViewController: UIDocumentPickerDelegate {
    func documentPicker(_ controller: UIDocumentPickerViewController,
                        didPickDocumentsAt urls: [URL]) {
        guard let url = urls.first else { return }

        // Security-scoped access must be started and stopped around the read,
        // or the file is unreadable even though the picker returned it.
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }

        guard let data = try? Data(contentsOf: url) else {
            status.text = "Could not read the selected file."
            return
        }
        let info = Reader.open(data)
        currentPage = 1
        status.text = (info["ok"] as? Bool == true)
            ? "\(info["title"] as? String ?? "Untitled") — \(info["format"] as? String ?? "?"), \(info["pages"] as? Int ?? 0) page(s)"
            : "Could not open: \(info["error"] as? String ?? "unknown error")"
        page.setNeedsDisplay()
    }
}

extension ViewController: UITextFieldDelegate {
    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        textField.resignFirstResponder()
        let query = (textField.text ?? "").trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { return true }

        let hits = Reader.execute("search", ["query": query])["hits"] as? [[String: Any]] ?? []
        status.text = "\(hits.count) result(s)"
        return true
    }
}
