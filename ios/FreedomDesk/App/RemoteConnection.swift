import FreedomDeskCore
import SwiftUI

/// One machine's connection: connect, trust question, live session, end, reconnect.
@MainActor
final class RemoteConnection: ObservableObject, Identifiable {
    enum Phase: Equatable {
        case connecting
        case confirmTrust(String)
        case live
        case ended(String)
        /// The host's key is not the pinned one. There is no way to continue from here.
        case keyMismatch(String)
    }

    /// Answers the trust question asked on the connect thread. Only the first answer counts.
    private final class TrustGate: @unchecked Sendable {
        private let answered = DispatchSemaphore(value: 0)
        private let lock = NSLock()
        private var value: Bool?

        func answer(_ yes: Bool) {
            lock.lock()
            defer { lock.unlock() }
            guard value == nil else { return }
            value = yes
            answered.signal()
        }

        func wait() -> Bool {
            answered.wait()
            lock.lock()
            defer { lock.unlock() }
            return value ?? false
        }
    }

    private final class Attempt: Sendable {
        let cancel = CancelHandle()
        let gate = TrustGate()
        func abort() {
            gate.answer(false)
            cancel.cancel()
        }
    }

    @Published private(set) var phase: Phase = .connecting {
        didSet { UIApplication.shared.isIdleTimerDisabled = phase == .live }
    }
    @Published private(set) var machine: Machine
    @Published private(set) var viewOnly = false
    @Published private(set) var zoomed = false
    @Published private(set) var rightOnce = false
    @Published private(set) var modifiers: Set<Modifier> = []
    @Published private(set) var keyboardShown = false
    @Published var panMode = false {
        didSet { screen.setPanMode(panMode) }
    }

    let screen = RemoteScreenView()
    private let onPinned: (Machine) -> Void
    private var attempt: Attempt?
    private var session: CoreSession?
    private var pendingView: Task<Void, Never>?
    private var sentView: ViewRequest?
    private var backgroundTask = UIBackgroundTaskIdentifier.invalid

    init(machine: Machine, onPinned: @escaping (Machine) -> Void) {
        self.machine = machine
        self.onPinned = onPinned
        screen.connection = self
        connect()
    }

    // MARK: lifecycle

    func connect() {
        disconnect()
        phase = .connecting
        let request: ConnectRequest
        do {
            request = ConnectRequest(
                address: try HostAddress(machine.address), identity: try IdentityStore.loadOrCreate(),
                pin: machine.fingerprint, viewerName: UIDevice.current.name)
        } catch {
            phase = .ended(error.localizedDescription)
            return
        }
        let attempt = Attempt()
        self.attempt = attempt
        // A thread of its own: the connect may block for minutes waiting for consent.
        Thread.detachNewThread { @Sendable [weak self] in
            let result = Result {
                try CoreSession.connect(request, cancel: attempt.cancel) { fingerprint in
                    DispatchQueue.main.async { [weak self] in self?.askTrust(fingerprint, attempt) }
                    return attempt.gate.wait()
                }
            }
            DispatchQueue.main.async { [weak self] in self?.finish(attempt, result) }
        }
    }

    private func askTrust(_ fingerprint: String, _ attempt: Attempt) {
        guard attempt === self.attempt else { return attempt.abort() }
        phase = .confirmTrust(fingerprint)
    }

    func answerTrust(_ yes: Bool) {
        guard case .confirmTrust(let fingerprint) = phase, let attempt else { return }
        if yes {
            machine.fingerprint = fingerprint
            onPinned(machine)
            phase = .connecting
        }
        attempt.gate.answer(yes)
    }

    private func finish(_ attempt: Attempt, _ result: Result<CoreSession, Error>) {
        guard attempt === self.attempt else {
            // Cancelled meanwhile; dropping the session closes it.
            if case .success(let s) = result { s.requestClose() }
            return
        }
        self.attempt = nil
        switch result {
        case .success(let s):
            session = s
            viewOnly = s.viewOnly
            sentView = nil
            phase = .live
            screen.start(screen: s.screen)
            pump(s)
        case .failure(let error):
            switch ConnectFailure(coreMessage: error.localizedDescription) {
            case .keyMismatch(let detail): phase = .keyMismatch(detail)
            case .other(let text): phase = .ended(text)
            }
        }
    }

    /// Forwards the session's events to the main thread until it ends.
    private func pump(_ s: CoreSession) {
        Thread.detachNewThread { @Sendable [weak self] in
            while true {
                let event = s.poll(timeoutMs: 500)
                if case .timeout = event { continue }
                DispatchQueue.main.async { [weak self] in self?.handle(event, from: s) }
                if case .ended = event { return }
            }
        }
    }

    private func handle(_ event: CoreSession.Event, from s: CoreSession) {
        guard s === session else { return }
        switch event {
        case .timeout: break
        case .frame:
            if let f = s.takeFrame() { screen.show(f) }
        case .cursorShape:
            if let c = s.cursorShape() { screen.show(c) }
        case .cursorMoved:
            if let p = s.cursorPosition() { screen.moveCursor(x: p.x, y: p.y, visible: p.visible) }
        case .ended:
            end(s.endReason ?? "Disconnected")
        }
    }

    private func end(_ reason: String) {
        disconnect()
        phase = .ended(reason)
    }

    /// Hang up or stop connecting. Leaves `phase` to the caller.
    func disconnect() {
        attempt?.abort()
        attempt = nil
        pendingView?.cancel()
        pendingView = nil
        session?.requestClose()
        session = nil
        modifiers = []
        setKeyboard(false)
        UIApplication.shared.isIdleTimerDisabled = false
    }

    /// iOS freezes sockets of background apps, so hang up properly instead of leaving a dead session.
    func enteredBackground() {
        switch phase {
        case .live, .connecting:
            finishBackgroundTask()
            backgroundTask = UIApplication.shared.beginBackgroundTask { self.finishBackgroundTask() }
            end("Disconnected because FreedomDesk was in the background.")
            Task {
                // Time for the goodbye to leave the phone.
                try? await Task.sleep(for: .seconds(1.5))
                finishBackgroundTask()
            }
        case .confirmTrust, .ended, .keyMismatch:
            // While comparing fingerprints people do switch apps.
            break
        }
    }

    private func finishBackgroundTask() {
        guard backgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(backgroundTask)
        backgroundTask = .invalid
    }

    // MARK: status

    var rttText: String? { session?.rttMs.map { "\(Int($0.rounded())) ms" } }

    // MARK: input

    var acceptsInput: Bool { session != nil && !viewOnly }

    func send(_ action: FdAction) {
        if acceptsInput { session?.send(action) }
    }

    func type(_ text: String) {
        send(KeyPlan.type(text, modifiers: modifiers))
    }

    func tapKey(_ keysym: UInt32) {
        send(KeyPlan.tap(keysym, modifiers: modifiers))
    }

    private func send(_ steps: [KeyStep]) {
        if acceptsInput { session?.send(steps) }
        // Modifiers are one-shot.
        if !modifiers.isEmpty { modifiers = [] }
    }

    func toggle(_ modifier: Modifier) { modifiers.formSymmetricDifference([modifier]) }

    func toggleRightOnce() { screen.setRightOnce(!rightOnce) }

    func toggleKeyboard() { setKeyboard(!keyboardShown) }

    private func setKeyboard(_ on: Bool) {
        if on {
            screen.becomeFirstResponder()
        } else if screen.isFirstResponder {
            screen.resignFirstResponder()
        }
    }

    // MARK: called by the screen view

    func keyboardChanged(_ shown: Bool) {
        if keyboardShown != shown { keyboardShown = shown }
    }

    func gestureStateChanged(zoomed: Bool, rightOnce: Bool) {
        if self.zoomed != zoomed { self.zoomed = zoomed }
        if self.rightOnce != rightOnce { self.rightOnce = rightOnce }
    }

    /// Ask the host for the visible part, once it holds still: every new size rebuilds its encoder.
    func wantView(_ v: ViewRequest) {
        pendingView?.cancel()
        pendingView = nil
        guard session != nil, v != sentView else { return }
        let onlyMoved = sentView?.sameSize(as: v) ?? true
        pendingView = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(onlyMoved ? 80 : 250))
            guard !Task.isCancelled, let self, let session = self.session else { return }
            self.sentView = v
            session.setView(v)
        }
    }
}
