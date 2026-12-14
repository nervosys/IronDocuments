// SPDX-License-Identifier: AGPL-3.0-or-later
import Foundation

/// The Rust core.
///
/// Everything the app knows how to do — open, search, edit, save, paint a page
/// — happens on the other side of these calls, in the same code the desktop,
/// web and Android builds run. This enum is a transport, not a place to put
/// behaviour: a feature implemented here would be one the other platforms and
/// any driving agent do not have.
enum Reader {

    /// Take ownership of a Rust string, decode it, and hand the memory back.
    ///
    /// Every FFI call that returns a string goes through here, so no call site
    /// can leak by forgetting `irondoc_string_free`.
    private static func take(_ pointer: UnsafeMutablePointer<CChar>?) -> String {
        guard let pointer else { return "{}" }
        defer { irondoc_string_free(pointer) }
        return String(cString: pointer)
    }

    private static func json(_ text: String) -> [String: Any] {
        (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any] ?? [:]
    }

    /// Choose this device's replica id, kept in `directory`, which the caller
    /// excludes from backup so a restore onto another device leaves it behind.
    static func configureReplica(_ directory: URL) -> [String: Any] {
        json(take(irondoc_configure_replica(directory.path)))
    }

    static func configureRecovery(_ directory: URL) -> [String: Any] {
        json(take(irondoc_configure_recovery(directory.path)))
    }

    /// Open a document from bytes. iOS gives security-scoped URLs, not paths.
    static func open(_ data: Data) -> [String: Any] {
        let text = data.withUnsafeBytes { buffer in
            take(irondoc_open(buffer.bindMemory(to: UInt8.self).baseAddress, data.count))
        }
        return json(text)
    }

    /// Run an action — the same names the other shells and any agent use.
    @discardableResult
    static func execute(_ action: String, _ params: [String: Any] = [:]) -> [String: Any] {
        guard let encoded = try? JSONSerialization.data(withJSONObject: params) else {
            return ["error": "Action parameters could not be encoded as JSON"]
        }
        return json(take(irondoc_execute(action, String(decoding: encoded, as: UTF8.self))))
    }

    /// Paint the current page into a replayable recording.
    static func renderPage(width: CGFloat, height: CGFloat, zoom: CGFloat) -> [[String: Any]] {
        let text = take(irondoc_render_page(Float(width), Float(height), Float(zoom)))
        return ((try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [[String: Any]]) ?? []
    }

    struct SaveDelivery {
        let token: String
        let bytes: Data
    }

    static func prepareSave() throws -> SaveDelivery {
        let packet = execute("prepare_save")
        guard let token = packet["token"] as? String,
              let values = packet["bytes"] as? [NSNumber] else {
            throw NSError(domain: "IronDocuments", code: 1,
                          userInfo: [NSLocalizedDescriptionKey: packet["error"] as? String ?? "Could not prepare save"])
        }
        return SaveDelivery(token: token, bytes: Data(values.map { $0.uint8Value }))
    }

    /// Compatibility bytes; preparation never acknowledges persistence.
    static func save() -> Data { (try? prepareSave().bytes) ?? Data() }

    static var isDirty: Bool { irondoc_is_dirty() }

    static func capabilities() -> [String: Any] { json(take(irondoc_capabilities())) }
}
