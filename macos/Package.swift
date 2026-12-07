// swift-tools-version: 5.10
import PackageDescription

let package = Package(
    name: "SameKitApp",
    platforms: [
        .macOS(.v14)
    ],
    products: [
        .executable(name: "SameKit", targets: ["SameKitApp"])
    ],
    targets: [
        .executableTarget(
            name: "SameKitApp",
            path: "Sources/SameKitApp"
        )
    ]
)
