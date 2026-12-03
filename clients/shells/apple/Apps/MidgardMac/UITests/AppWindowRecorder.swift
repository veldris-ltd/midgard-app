import AVFoundation
import ScreenCaptureKit
import XCTest

/// Records Midgard's own windows to an .mp4 with ScreenCaptureKit, for App Review's
/// walk-through (28 Nov 2026). Only the app's windows are captured: the desktop, other
/// apps and notifications never appear. Used only by `ReviewWalkthroughTests`, which runs
/// when asked. The test runner needs Screen Recording permission.
final class AppWindowRecorder: NSObject, SCStreamOutput, @unchecked Sendable {
    private var stream: SCStream?
    private var writer: AVAssetWriter?
    private var input: AVAssetWriterInput?
    private var started = false
    private let queue = DispatchQueue(label: "midgard.recorder")
    let url: URL

    init(url: URL) {
        self.url = url
    }

    /// Starts recording the display that shows the app with `bundleID`, keeping only that
    /// app's windows.
    func start(bundleID: String) async throws {
        try? FileManager.default.removeItem(at: url)
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        guard let app = content.applications.first(where: { $0.bundleIdentifier == bundleID }) else {
            throw NSError(domain: "recorder", code: 1, userInfo: [NSLocalizedDescriptionKey: "\(bundleID) is not on screen"])
        }
        let windows = content.windows.filter { $0.owningApplication?.bundleIdentifier == bundleID }
        let main = windows.max { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }
        let display = content.displays.first { d in main.map { w in d.frame.intersects(w.frame) } ?? false }
            ?? content.displays[0]
        let filter = SCContentFilter(display: display, including: [app], exceptingWindows: [])
        let config = SCStreamConfiguration()
        // Points to pixels at the display's own scale; even sizes for H.264.
        let scale = Int(NSScreen.screens.first { $0.frame.width == display.frame.width }?.backingScaleFactor ?? 1)
        config.width = (display.width * scale) / 2 * 2
        config.height = (display.height * scale) / 2 * 2
        config.minimumFrameInterval = CMTime(value: 1, timescale: 30)
        config.showsCursor = true
        config.pixelFormat = kCVPixelFormatType_32BGRA

        let writer = try AVAssetWriter(outputURL: url, fileType: .mp4)
        let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: config.width,
            AVVideoHeightKey: config.height,
            AVVideoCompressionPropertiesKey: [AVVideoAverageBitRateKey: 8_000_000],
        ])
        input.expectsMediaDataInRealTime = true
        writer.add(input)
        self.writer = writer
        self.input = input

        let stream = SCStream(filter: filter, configuration: config, delegate: nil)
        try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
        try await stream.startCapture()
        self.stream = stream
    }

    func stop() async {
        try? await stream?.stopCapture()
        stream = nil
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            queue.async {
                self.input?.markAsFinished()
                if let writer = self.writer, writer.status == .writing {
                    writer.finishWriting { done.resume() }
                } else {
                    done.resume()
                }
            }
        }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer buffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen, buffer.isValid, let writer, let input else { return }
        // Only complete frames: ScreenCaptureKit also sends idle and blank ones.
        guard let attachments = CMSampleBufferGetSampleAttachmentsArray(buffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let raw = attachments.first?[.status] as? Int, SCFrameStatus(rawValue: raw) == .complete else { return }
        if !started {
            writer.startWriting()
            writer.startSession(atSourceTime: buffer.presentationTimeStamp)
            started = true
        }
        if input.isReadyForMoreMediaData { input.append(buffer) }
    }
}
