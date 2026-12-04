import Foundation
import MidgardCore

/// What happened to a persona's saved state at sign-in.
public enum RestoreOutcome: Equatable, Sendable {
    /// No file for this persona: the cache starts empty and reads fetch.
    case fresh
    case restored(kept: UInt32)
    /// Restored, but the queued changes in it could not be read at this clearance.
    case restoredPendingDropped(kept: UInt32)
    /// The file was older than the newest kept for this persona (a rollback): deleted.
    case discardedStale
    /// The file did not open or parse: deleted.
    case discardedUnreadable
}

/// The session's steps over the core, its sealed files and the platform key, in the
/// order they must happen. Synchronous, and only ever called on `CoreGateway`'s queue,
/// so a file write and the core call it follows cannot interleave with another call.
/// It never runs inside the key root. [FR-C-1] [FR-C-4] [FR-C-9] [AC-C-13]
public final class SessionController {
    public enum Failure: Error, Equatable {
        case notEnrolled
        /// The persona's kept generation (or the naming key) could not be read: signing
        /// in would import with no rollback check, so it is refused and the client
        /// locked again. The file is kept for the next attempt.
        case keychainUnavailable
        /// The persona's state file exists but could not be read just now (for example
        /// file protection while the device is locked): kept, sign-in can be retried.
        case stateFileUnavailable
    }

    public let client: MidgardClientProtocol
    public let store: PersonaStateStore
    public let keyRoot: PlatformKeyRoot

    public init(client: MidgardClientProtocol, store: PersonaStateStore, keyRoot: PlatformKeyRoot) {
        self.client = client
        self.store = store
        self.keyRoot = keyRoot
    }

    public func isEnrolled() throws -> Bool { try store.loadKeys() != nil }

    /// First use: make and store the sealed keys (no prompt).
    public func enrol() throws {
        let keys = try client.enrol()
        // The kind first: keys saved without it would be refused at the next launch.
        try KeyRootFactory.record(keyRoot.kind, secrets: store.secrets)
        try store.saveKeys(keys)
    }

    /// Unlock (one prompt) as `persona`, then load that persona's state file.
    public func signIn(_ persona: String) throws -> (SessionInfo, RestoreOutcome) {
        guard let keys = try store.loadKeys() else { throw Failure.notEnrolled }
        let info = try client.unlock(keys: keys, personaId: persona)
        let outcome: RestoreOutcome
        do {
            outcome = try restore(persona)
        } catch {
            try? client.lock()
            throw error
        }
        return ((try? client.statusChips()).map { SessionInfo(persona: info.persona, chips: $0) } ?? info, outcome)
    }

    /// Load `persona`'s file with the generation kept for that persona. On `Stale` or
    /// any other import error the file is deleted (the next read refetches); the
    /// generation stays. With no file but a kept generation, the core is still told the
    /// generation, so its next export is numbered above every file seen. If the kept
    /// generation cannot be read, nothing is imported (`Failure.keychainUnavailable`);
    /// if an existing file cannot be read now, it is kept (`Failure.stateFileUnavailable`).
    func restore(_ persona: String) throws -> RestoreOutcome {
        let minimum: UInt64
        do { minimum = try store.minGeneration(for: persona) } catch { throw Failure.keychainUnavailable }
        let file: Data?
        do { file = try store.load(persona: persona) } catch { throw Failure.stateFileUnavailable }  // kept; retry
        guard let file else {
            if minimum > 0 { _ = try? client.importState(file: Data(), minGeneration: minimum) }
            return .fresh
        }
        do {
            let report = try client.importState(file: file, minGeneration: minimum)
            return report.pendingDropped ? .restoredPendingDropped(kept: report.kept) : .restored(kept: report.kept)
        } catch {
            try? store.discard(persona: persona)
            if case ClientError.Stale = error { return .discardedStale }
            return .discardedUnreadable
        }
    }

    /// Export the signed-in persona's state: the file first, then its generation.
    public func persist() throws {
        let persona = try client.sessionPersona()
        try store.save(try client.exportState(), persona: persona.id)
    }

    /// Save, then lock. A failed save does not keep the session open.
    public func lock() throws {
        let saved = Result { try persist() }
        try client.lock()
        try saved.get()
    }

    /// Save the current persona, switch (refused while changes are unsent), then load
    /// the new persona's file.
    public func switchPersona(_ persona: String) throws -> (SessionInfo, RestoreOutcome) {
        try persist()
        let info = try client.switchPersona(personaId: persona)
        let outcome: RestoreOutcome
        do {
            outcome = try restore(persona)
        } catch {
            try? client.lock()
            throw error
        }
        return ((try? client.statusChips()).map { SessionInfo(persona: info.persona, chips: $0) } ?? info, outcome)
    }

    public func rows(_ collection: String) throws -> [ConsoleRow] {
        let rows = try client.collectionRows(collection: collection)
        try persist()
        return rows
    }

    public func requestAction(_ action: ActionInput) throws -> (String, StatusChips) {
        let id = try client.requestAction(action: action)
        try persist()
        return (id, try client.statusChips())
    }

    public func actionStatus(_ id: String) throws -> ActionStatus {
        try client.actionStatus(actionId: id)
    }

    public func setOffline(_ offline: Bool) throws -> StatusChips {
        try client.setOffline(offline: offline)
    }

    public func syncNow() throws -> SyncReport {
        let report = try client.syncNow()
        try persist()
        return report
    }

    // MARK: Your Data

    /// The imported files, sealed under the device root by the core (one file for the
    /// device: every persona reads them through its own clearance).
    var userDataURL: URL { store.directory.appendingPathComponent("user-data.sealed") }

    /// Import files (checked and audited in the core), then keep the sealed copy, then
    /// (only after the file is in place) its generation, as for a persona's state file.
    public func importData(ontology: NamedFile?, files: [NamedFile]) throws -> ImportOutcome {
        let kept = try store.userDataGeneration()
        let outcome = try client.importData(ontology: ontology, files: files, minGeneration: kept)
        try AtomicFile.write(outcome.sealed, to: userDataURL)
        try store.keepUserDataGeneration(outcome.generation)
        try persist()
        return outcome
    }

    /// Install the sealed copy after a sign-in; one that does not open or check, or is
    /// older than the generation kept (a rollback), is deleted. Nothing imported: an
    /// empty summary. An unreadable kept generation installs nothing.
    public func restoreUserData() throws -> UserDataSummary {
        guard FileManager.default.fileExists(atPath: userDataURL.path) else { return client.userDataSummary() }
        let kept = try store.userDataGeneration()
        let sealed = try Data(contentsOf: userDataURL)
        do {
            return try client.restoreUserData(sealed: sealed, minGeneration: kept)
        } catch {
            try? AtomicFile.remove(userDataURL)
            throw error
        }
    }

    /// Take the imported data out (audited in the core), raise the kept generation past
    /// the sealed copy's, then delete the copy: one kept from before and put back is
    /// refused as a rollback (review of #104), with or without the delete.
    public func removeImportedData() throws -> String {
        let audit = try client.removeImportedData()
        try store.keepUserDataGeneration(try store.userDataGeneration() + 1)
        try? AtomicFile.remove(userDataURL)
        try persist()
        return audit
    }

    /// Reset demo: lock and reload the dataset, delete every file and keychain item
    /// this app keeps, and the platform key.
    /// Every step runs even if an earlier one fails; the first error is reported.
    public func resetDemo() throws {
        var errors: [Error] = []
        for step in [{ try self.client.resetDemo() }, { try self.store.reset() }, { try self.keyRoot.destroyKey() },
                     { try KeyRootFactory.forgetChoice(secrets: self.store.secrets) }] as [() throws -> Void] {
            do { try step() } catch { errors.append(error) }
        }
        if let first = errors.first { throw first }
    }
}
