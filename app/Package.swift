// swift-tools-version: 5.10
import PackageDescription
import Foundation

// scripts/core.sh builds the core first into this folder.
let coreLibraries = ProcessInfo.processInfo.environment["VINCENNES_CORE_LIB"]
    ?? "\(Context.packageDirectory)/../core/target/universal"

let package = Package(
    name: "Vincennes",
    platforms: [.macOS(.v14)],
    products: [.executable(name: "Vincennes", targets: ["Vincennes"])],
    targets: [
        .target(name: "CVincennes"),
        .target(
            name: "VincennesKit",
            dependencies: ["CVincennes"],
            linkerSettings: [
                .unsafeFlags(["-L\(coreLibraries)"]),
                .linkedLibrary("vincennes_ffi"),
                .linkedFramework("Security"),
                .linkedFramework("SystemConfiguration"),
                .linkedFramework("CoreFoundation"),
                .linkedFramework("WebKit"),
                .linkedLibrary("iconv"),
            ]
        ),
        .executableTarget(name: "Vincennes", dependencies: ["VincennesKit"]),
        .testTarget(name: "VincennesKitTests", dependencies: ["VincennesKit"]),
    ]
)
