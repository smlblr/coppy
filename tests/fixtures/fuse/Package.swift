// swift-tools-version:5.9
import PackageDescription

let package = Package(
    name: "fuse-fixture",
    dependencies: [
        .package(url: "https://github.com/krisk/fuse-swift", revision: "26ba868691b2d8b7bf2b1322951eb591be70ccca")
    ],
    targets: [
        .executableTarget(
            name: "fuse-fixture",
            dependencies: [
                .product(name: "Fuse", package: "fuse-swift")
            ],
            path: "Sources/fuse-fixture"
        )
    ]
)
