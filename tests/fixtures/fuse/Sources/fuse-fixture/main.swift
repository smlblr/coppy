import Foundation
import Fuse

struct Inputs: Decodable {
    struct ExactPair: Decodable {
        let title: String
        let query: String
    }
    let titles: [String]
    let queries: [String]
    let exact_pairs: [ExactPair]
}

struct PairOutput: Encodable {
    let title_index: Int
    let query_index: Int
    let score: Double?
    let ranges: [[Int]]
}

struct ExactCheckOutput: Encodable {
    let title: String
    let query: String
    let range: [Int]?
}

struct FixtureOutput: Encodable {
    let pairs: [PairOutput]
    let exact_checks: [ExactCheckOutput]
}

let inputURL = URL(fileURLWithPath: "inputs.json")
let inputData = try Data(contentsOf: inputURL)
let inputs = try JSONDecoder().decode(Inputs.self, from: inputData)

let fuse = Fuse(location: 0, distance: 100, threshold: 0.7, maxPatternLength: 32, isCaseSensitive: false, tokenize: false)
let fuzzyTextLimit = 5_000

var pairs: [PairOutput] = []
pairs.reserveCapacity(inputs.titles.count * inputs.queries.count)

for (qIdx, query) in inputs.queries.enumerated() {
    let pattern = fuse.createPattern(from: query)
    for (tIdx, rawTitle) in inputs.titles.enumerated() {
        var searchString = rawTitle
        if searchString.count > fuzzyTextLimit {
            let stopIndex = searchString.index(searchString.startIndex, offsetBy: fuzzyTextLimit)
            searchString = String(searchString[...stopIndex])
        }
        if let res = fuse.search(pattern, in: searchString) {
            let encodedRanges = res.ranges.map { [$0.lowerBound, $0.upperBound] }
            pairs.append(PairOutput(
                title_index: tIdx,
                query_index: qIdx,
                score: res.score,
                ranges: encodedRanges
            ))
        } else {
            pairs.append(PairOutput(
                title_index: tIdx,
                query_index: qIdx,
                score: nil,
                ranges: []
            ))
        }
    }
}

var exactChecks: [ExactCheckOutput] = []
for pair in inputs.exact_pairs {
    if let r = pair.title.range(of: pair.query, options: .caseInsensitive, range: nil, locale: nil) {
        let lower = pair.title.distance(from: pair.title.startIndex, to: r.lowerBound)
        let upper = pair.title.distance(from: pair.title.startIndex, to: r.upperBound)
        exactChecks.append(ExactCheckOutput(title: pair.title, query: pair.query, range: [lower, upper]))
    } else {
        exactChecks.append(ExactCheckOutput(title: pair.title, query: pair.query, range: nil))
    }
}

let output = FixtureOutput(pairs: pairs, exact_checks: exactChecks)
let encoder = JSONEncoder()
encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
let jsonData = try encoder.encode(output)
FileHandle.standardOutput.write(jsonData)
FileHandle.standardOutput.write(Data("\n".utf8))
