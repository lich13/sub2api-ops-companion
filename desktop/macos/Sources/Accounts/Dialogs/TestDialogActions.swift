import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// One output of a test media event, kept in event order. `data:` audio and video are written to
/// `TestMediaFiles`; nothing is kept beyond the open dialog.
public struct TestMediaOutput: Identifiable {
    public enum Kind: String, Sendable {
        case image
        case audio
        case video
    }

    public enum Source {
        case pending
        case image(NSImage)
        case remote(URL)
        case file(URL)
        case invalid
    }

    public let id: Int
    public let kind: Kind
    public var source: Source
}

public enum ResolvedTestMedia: Sendable, Equatable {
    case imageData(Data)
    case remote(URL)
    case file(URL)
    case invalid
}

/// Temporary directory for decoded test media of one dialog; removed on close or release.
public final class TestMediaFiles: Sendable {
    public let directory: URL

    public init() {
        directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("sub2ops-test-media-\(UUID().uuidString.lowercased())", isDirectory: true)
    }

    public func removeAll() {
        try? FileManager.default.removeItem(at: directory)
    }

    deinit {
        removeAll()
    }
}

/// Immediate connection test run of `TestDialogSheet`, matching `start`/`cancel` in `desktop/src/TestDialog.tsx`.
@MainActor
@Observable
public final class TestDialogRun {
    public internal(set) var running: Bool = false
    /// A cancel request is in flight; events keep being applied until the server reports the outcome.
    public private(set) var cancelling: Bool = false
    /// The server reported the job of this run as cancelled.
    public private(set) var cancelled: Bool = false
    public private(set) var operationId: String? = nil
    public internal(set) var statusLine: String = ""
    public private(set) var outputText: String = ""
    public private(set) var media: [TestMediaOutput] = []
    public internal(set) var errorText: String = ""
    public private(set) var durationMs: Double? = nil
    public private(set) var completedAt: String? = nil
    public let mediaFiles = TestMediaFiles()
    @ObservationIgnored private var mediaEpoch: UInt64 = 0
    @ObservationIgnored private var runSerial: UInt64 = 0

    public init() {}

    nonisolated public static func mediaURLs(in event: TestEvent) -> [(kind: TestMediaOutput.Kind, url: String)] {
        let candidates: [(TestMediaOutput.Kind, String?)] = [
            (.image, event.image_url), (.audio, event.audio_url), (.video, event.video_url),
        ]
        return candidates.compactMap { kind, url in
            guard let url, !url.isEmpty else { return nil }
            return (kind, url)
        }
    }

    nonisolated public static func decodeDataURL(_ raw: String) -> (mime: String, data: Data)? {
        guard raw.hasPrefix("data:"), let comma = raw.firstIndex(of: ",") else { return nil }
        let header = raw[raw.index(raw.startIndex, offsetBy: 5)..<comma].split(separator: ";")
        let mime = header.first.map { $0.lowercased() } ?? ""
        let payload = raw[raw.index(after: comma)...]
        let data: Data?
        if header.dropFirst().contains("base64") {
            data = Data(base64Encoded: Data(payload.utf8), options: .ignoreUnknownCharacters)
        } else {
            data = String(payload).removingPercentEncoding.map { Data($0.utf8) }
        }
        guard let data else { return nil }
        return (mime, data)
    }

    nonisolated public static func resolveMedia(
        kind: TestMediaOutput.Kind,
        url raw: String,
        directory: URL
    ) -> ResolvedTestMedia {
        if raw.hasPrefix("data:") {
            guard let decoded = decodeDataURL(raw), decoded.mime.hasPrefix("\(kind.rawValue)/") else {
                return .invalid
            }
            if kind == .image {
                return .imageData(decoded.data)
            }
            let ext = UTType(mimeType: decoded.mime)?.preferredFilenameExtension ?? (kind == .audio ? "mp3" : "mp4")
            let file = directory.appendingPathComponent("\(UUID().uuidString.lowercased()).\(ext)")
            do {
                try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
                try decoded.data.write(to: file)
                return .file(file)
            } catch {
                return .invalid
            }
        }
        guard let url = URL(string: raw), url.scheme?.lowercased() == "https", url.host != nil else {
            return .invalid
        }
        return .remote(url)
    }

    public func discardMedia() {
        mediaEpoch &+= 1
        media = []
        mediaFiles.removeAll()
    }

    func appendMedia(from event: TestEvent) {
        let epoch = mediaEpoch
        let directory = mediaFiles.directory
        for (kind, url) in Self.mediaURLs(in: event) {
            let index = media.count
            media.append(TestMediaOutput(id: index, kind: kind, source: .pending))
            Task { [weak self] in
                let resolved = await Task.detached(priority: .userInitiated) {
                    Self.resolveMedia(kind: kind, url: url, directory: directory)
                }.value
                guard let self, self.mediaEpoch == epoch, self.media.indices.contains(index) else {
                    if case .file(let file) = resolved {
                        try? FileManager.default.removeItem(at: file)
                    }
                    return
                }
                switch resolved {
                case .imageData(let data):
                    self.media[index].source = NSImage(data: data).map(TestMediaOutput.Source.image) ?? .invalid
                case .remote(let remote):
                    self.media[index].source = .remote(remote)
                case .file(let file):
                    self.media[index].source = .file(file)
                case .invalid:
                    self.media[index].source = .invalid
                }
            }
        }
    }

    /// Applies one streamed event; returns true for a terminal event.
    func receive(_ event: TestEvent) -> Bool {
        switch event.type {
        case "content":
            if let chunk = event.text {
                outputText.append(chunk)
                if outputText.utf8.count > 550_000 {
                    outputText = String(outputText.suffix(500_000))
                }
            }
        case "status":
            statusLine = event.text ?? ""
        case "test_start":
            statusLine = event.model ?? "测试中"
        case "image", "audio", "video":
            appendMedia(from: event)
        case "error", "test_complete":
            durationMs = event.duration_ms
            completedAt = event.completed_at
            statusLine = (event.type == "test_complete" && event.success == true) ? "测试通过" : "测试失败"
            if let err = event.error, !err.isEmpty {
                errorText = err
            }
            return true
        default:
            break
        }
        return false
    }

    public func start(
        account: Account,
        payload: [String: JSONValue],
        store: AppStore,
        lifecycle: DialogTaskLifecycle,
        generation activeGen: UInt64
    ) async {
        let capturedKey = store.connectionKey
        runSerial &+= 1
        operationId = nil
        cancelling = false
        cancelled = false
        running = true
        outputText = ""
        discardMedia()
        errorText = ""
        durationMs = nil
        completedAt = nil
        statusLine = "正在连接"
        var terminalReceived = false
        var lastStatus = ""

        defer {
            if lifecycle.canContinue(generation: activeGen, connectionKey: store.connectionKey) {
                lifecycle.bindJob(nil, generation: activeGen)
                operationId = nil
                running = false
                if cancelled {
                    statusLine = "已取消，未重放请求"
                }
            }
            if store.connectionKey == capturedKey {
                store.refresh()
            }
        }

        do {
            var job = try await store.operations.submitOperation(
                account: account,
                action: "test",
                payload: payload
            )

            // Cancel was clicked before job.id arrived: cancel the job on the server now and follow
            // what it returns, so a test that already started or finished shows its own result.
            // If the request fails the dialog keeps following the submitted job; it never resubmits.
            if cancelling {
                if !OperationStore.isTerminal(job.status) {
                    do {
                        job = try await store.operations.cancelJobId(job.id)
                    } catch {
                        if lifecycle.canContinue(generation: activeGen, connectionKey: store.connectionKey) {
                            errorText = error.localizedDescription
                        }
                    }
                }
                cancelling = false
                cancelled = job.status == "cancelled"
            }

            // Do not start polling if the dialog was closed or connection switched while submitOperation was in flight.
            guard !Task.isCancelled,
                  lifecycle.canContinue(generation: activeGen, connectionKey: store.connectionKey)
            else { return }

            let jobId = job.id
            lifecycle.bindJob(jobId, generation: activeGen)
            operationId = jobId
            _ = try await store.operations.followOperation(
                initial: job,
                onEvent: { [weak self] event in
                    guard let self,
                          lifecycle.canContinue(generation: activeGen, connectionKey: store.connectionKey, jobId: jobId)
                    else { return }
                    if self.receive(event) {
                        terminalReceived = true
                    }
                },
                onUpdate: { [weak self] updated in
                    guard let self,
                          lifecycle.canContinue(generation: activeGen, connectionKey: store.connectionKey, jobId: jobId)
                    else { return }
                    lastStatus = updated.status
                    if let ms = updated.result?.duration_ms {
                        self.durationMs = Double(ms)
                    }
                }
            )
            if !terminalReceived && !cancelled
                && lifecycle.canContinue(generation: activeGen, connectionKey: store.connectionKey, jobId: jobId)
            {
                errorText = "连接结束，未收到完成结果"
            }
        } catch is CancellationError {
            return
        } catch {
            guard lifecycle.canContinue(generation: activeGen, connectionKey: store.connectionKey) else { return }
            if cancelled || (cancelling && lastStatus == "cancelled") {
                cancelled = true
            } else {
                errorText = error.localizedDescription
                statusLine = "测试失败"
            }
        }
    }

    /// Without a job ID the submission path sends the cancel request once the ID arrives. The run
    /// keeps applying events while the request is in flight and ends with the server's outcome: a
    /// started test may still complete. A failed request is shown even after the run has ended.
    public func cancel(store: AppStore) async {
        guard running, !cancelling, !cancelled else { return }
        let capturedKey = store.connectionKey
        let serial = runSerial
        cancelling = true
        guard let id = operationId else { return }
        do {
            let stopped = try await store.operations.cancelJobId(id)
            guard runSerial == serial, store.connectionKey == capturedKey else { return }
            cancelling = false
            if stopped.status == "cancelled" {
                cancelled = true
                if !running {
                    statusLine = "已取消，未重放请求"
                    errorText = ""
                }
            }
        } catch {
            guard runSerial == serial, store.connectionKey == capturedKey else { return }
            cancelling = false
            errorText = error.localizedDescription
        }
    }
}

extension TestDialogSheet {
    var running: Bool {
        get { run.running }
        nonmutating set { run.running = newValue }
    }

    var errorText: String {
        get { run.errorText }
        nonmutating set { run.errorText = newValue }
    }

    /// MIME type from the file extension; nil when it does not match the required media type.
    nonisolated public static func attachmentMIME(forPathExtension ext: String, audio: Bool) -> String? {
        guard let mime = UTType(filenameExtension: ext.lowercased())?.preferredMIMEType?.lowercased(),
              mime.hasPrefix(audio ? "audio/" : "image/")
        else { return nil }
        return mime
    }

    func clearMedia() {
        attachedFileName = ""
        attachedDataURL = ""
    }

    func clearMediaIfNeeded(nextModel: String) {
        let nextIsImg = account.platform == "openai" && mode == "default" && nextModel.hasPrefix("gpt-image-")
        if nextIsImg != isOpenAIImageModel {
            clearMedia()
        }
    }

    func switchMode(_ next: String) {
        clearMedia()
        mode = next
        model = Self.preferredModel(candidateModels, platform: account.platform, mode: next)
        prompt = Self.defaultPrompts[next] ?? ""
    }

    func loadCandidateModels(refresh: Bool) async {
        _ = await lifecycle.loadModels(
            accountId: account.id,
            refresh: refresh,
            online: store.state.online,
            connectionKey: store.connectionKey,
            errorPrefix: "模型列表读取失败："
        )
    }

    func fillCycleTime() async {
        guard store.state.online, !cycleBusy, !running, lifecycle.isOpen else { return }
        let capturedDialogSeq = lifecycle.dialogSeq
        cycleBusy = true
        errorText = ""
        defer {
            if lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey) {
                cycleBusy = false
            }
        }
        do {
            let usage: UsageSummary?
            if account.usage?.native_read == true {
                usage = try await RustBridge.shared.api("GET", "/accounts/\(account.id)/usage")
            } else {
                usage = account.usage
            }
            guard !Task.isCancelled,
                  lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey)
            else { return }
            guard let targetDate = Self.nextCycleAppointmentDate(
                usage: usage,
                windows: usage?.windows ?? account.usage_windows ?? []
            ) else {
                errorText = "暂无可用的周期重置时间，请手动设置预约时间。"
                return
            }
            scheduledText = Self.formatBeijingTimestamp(targetDate)
        } catch {
            if lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey) {
                errorText = "周期时间读取失败：\(error.localizedDescription)"
            }
        }
    }

    func handleClose() {
        lifecycle.close()
        clearMedia()
        run.discardMedia()
        onClose()
    }

    func pickAttachment() {
        clearMedia()
        errorText = ""
        let isAudio = (mode == "stt")
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        panel.allowedContentTypes = isAudio ? [.audio] : [.png, .jpeg, .webP, .gif]
        guard panel.runModal() == .OK, let url = panel.url else { return }
        guard let mime = Self.attachmentMIME(forPathExtension: url.pathExtension, audio: isAudio) else {
            errorText = "文件格式不支持"
            return
        }
        let data: Data
        do {
            data = try Data(contentsOf: url)
        } catch {
            errorText = "素材读取失败，请重新选择文件"
            return
        }
        let maxBytes = (isAudio ? 6 : 4) * 1024 * 1024
        guard data.count <= maxBytes else {
            errorText = isAudio ? "音频不得超过 6 MiB" : "图片不得超过 4 MiB"
            return
        }
        attachedFileName = url.lastPathComponent
        attachedDataURL = "data:\(mime);base64,\(data.base64EncodedString())"
    }

    func startRun(capturedGen: UInt64? = nil) async {
        let activeGen = capturedGen ?? lifecycle.generation
        guard store.state.online, !running, !cycleBusy, lifecycle.isOpen else { return }

        if execution != .now {
            let continuous = (execution == .cycle)
            var scheduledISO: String? = nil
            if !continuous {
                if scheduledText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    errorText = "请填写预约时间。"
                    return
                }
                guard let date = Self.parseBeijingAppointment(scheduledText) else {
                    errorText = "预约时间无效，请选择有效日期并精确到秒。"
                    return
                }
                guard date > Date() else {
                    errorText = "预约时间须晚于当前北京时间。"
                    return
                }
                scheduledISO = BeijingTime.isoUTCString(from: date)
            } else if hasExistingCycle {
                errorText = "此账号已有连续预约，请先停止现有预约。"
                return
            }

            running = true
            errorText = ""
            defer {
                if lifecycle.canContinue(generation: activeGen, connectionKey: store.connectionKey) {
                    running = false
                }
            }
            do {
                let job = try await store.operations.submitOperation(
                    account: account,
                    action: "test",
                    payload: [
                        "confirmed": .bool(true),
                        "mode": .string(account.platform == "grok" ? "text" : "default"),
                        "model_id": .string(model),
                        "prompt": .string(""),
                    ],
                    scheduledAt: scheduledISO,
                    repeatMode: continuous ? "quota_cycle" : nil
                )
                guard lifecycle.canContinue(generation: activeGen, connectionKey: store.connectionKey) else { return }
                if job.status == "needs_confirmation" || job.repeat_state == "needs_confirmation" || job.status == "failed" {
                    errorText = job.repeat_reason ?? job.reason ?? "预约需确认，请核对后重新提交。"
                } else {
                    store.refresh()
                    handleClose()
                }
            } catch {
                if lifecycle.canContinue(generation: activeGen, connectionKey: store.connectionKey) {
                    errorText = error.localizedDescription
                }
            }
            return
        }

        let effectivePrompt: String
        if hasPromptField {
            let fallback = isOpenAIImageModel ? (Self.defaultPrompts["image"] ?? "") : (Self.defaultPrompts[mode] ?? "")
            effectivePrompt = prompt.isEmpty ? fallback : prompt
        } else {
            effectivePrompt = ""
        }

        var payload: [String: JSONValue] = [
            "confirmed": .bool(true),
            "mode": .string(mode),
            "model_id": .string(isStandaloneMode ? "" : model),
            "prompt": .string(effectivePrompt),
        ]
        if !attachedDataURL.isEmpty {
            payload[mode == "stt" ? "audio_data_url" : "image_data_url"] = .string(attachedDataURL)
        }

        await run.start(
            account: account,
            payload: payload,
            store: store,
            lifecycle: lifecycle,
            generation: activeGen
        )
    }

    func cancelRun() async {
        await run.cancel(store: store)
    }
}
