import AppKit
import Foundation
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

@MainActor
enum SnapshotRenderUtility {
    static func ensureAppKit() {
        if NSApp == nil {
            _ = NSApplication.shared
            NSApp?.setActivationPolicy(.prohibited)
        }
    }

    static func teardownWindow(_ window: NSWindow) {
        window.contentView = nil
        for child in window.childWindows ?? [] {
            child.isReleasedWhenClosed = false
            window.removeChildWindow(child)
            child.orderOut(nil)
            child.close()
        }
        window.isReleasedWhenClosed = false
        window.orderOut(nil)
        window.close()
    }

    static func renderPNG<V: View>(
        view: V,
        size: CGSize,
        dark: Bool,
        outputURL: URL
    ) throws {
        ensureAppKit()
        let appearanceName: NSAppearance.Name = dark ? .darkAqua : .aqua
        guard let appearance = NSAppearance(named: appearanceName) else { return }

        let window = NSWindow(
            contentRect: CGRect(origin: .zero, size: size),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.appearance = appearance
        window.backgroundColor = dark
            ? NSColor(srgbRed: 0x17 / 255.0, green: 0x19 / 255.0, blue: 0x1F / 255.0, alpha: 1.0)
            : NSColor(srgbRed: 0xF5 / 255.0, green: 0xF6 / 255.0, blue: 0xF9 / 255.0, alpha: 1.0)
        window.isReleasedWhenClosed = false
        defer { teardownWindow(window) }

        let themedView = view
            .environment(\.colorScheme, dark ? .dark : .light)
            .frame(width: size.width, height: size.height)
        let hosting = NSHostingView(rootView: themedView)
        hosting.appearance = appearance
        hosting.frame = CGRect(origin: .zero, size: size)
        window.contentView = hosting
        window.makeFirstResponder(nil)
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.03))
        hosting.layoutSubtreeIfNeeded()

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            return
        }
        appearance.performAsCurrentDrawingAppearance {
            hosting.cacheDisplay(in: hosting.bounds, to: rep)
        }
        assertNonBlankBitmap(rep, outputURL: outputURL)
        if let pngData = rep.representation(using: .png, properties: [:]) {
            try FileManager.default.createDirectory(
                at: outputURL.deletingLastPathComponent(),
                withIntermediateDirectories: true
            )
            try pngData.write(to: outputURL)
        }
    }

    private static func assertNonBlankBitmap(_ rep: NSBitmapImageRep, outputURL: URL) {
        let w = rep.pixelsWide
        let h = rep.pixelsHigh
        #expect(w > 0 && h > 0, "Empty bitmap for \(outputURL.lastPathComponent)")
        guard w > 4, h > 4, let baseColor = rep.colorAt(x: 2, y: 2)?.usingColorSpace(.sRGB) else {
            return
        }
        var foregroundSamples = 0
        let stepX = max(1, w / 80)
        let stepY = max(1, h / 80)
        for y in stride(from: 0, to: h, by: stepY) {
            for x in stride(from: 0, to: w, by: stepX) {
                guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { continue }
                let diff = abs(c.redComponent - baseColor.redComponent)
                    + abs(c.greenComponent - baseColor.greenComponent)
                    + abs(c.blueComponent - baseColor.blueComponent)
                if diff > 0.08 {
                    foregroundSamples += 1
                }
            }
        }
        #expect(foregroundSamples >= 12, "Blank or uniform render in \(outputURL.lastPathComponent)")
    }
}
