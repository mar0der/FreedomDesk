import CoreGraphics
import Foundation
import FreedomDeskCore

private let rgb = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()

extension CoreFrame {
    /// The picture without copying it: the image owns the library's buffer from now on.
    func makeImage() -> CGImage? {
        guard let p = release() else { return nil }
        let f = p.pointee
        guard let rgba = f.rgba, width > 0, height > 0, f.rgba_len == width * height * 4,
              let provider = CGDataProvider(
                  dataInfo: UnsafeMutableRawPointer(p), data: UnsafeRawPointer(rgba), size: f.rgba_len,
                  releaseData: { info, _, _ in fd_frame_free(info?.assumingMemoryBound(to: FdFrame.self)) })
        else {
            fd_frame_free(p)
            return nil
        }
        return CGImage(
            width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: rgb, bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
            provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }
}

extension CoreCursorShape {
    func makeImage() -> CGImage? {
        guard rgba.count == width * height * 4, let provider = CGDataProvider(data: rgba as CFData) else { return nil }
        return CGImage(
            width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: rgb, bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue),
            provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }
}
