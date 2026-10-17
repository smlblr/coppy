import System from 'system';

import placementTests from './placement.test.js';
import protocolTests from './protocol.test.js';

const suites = [protocolTests, placementTests];
let failures = 0;
let ran = 0;

for (const suite of suites) {
    for (const {name, fn} of suite) {
        try {
            ran += 1;
            await fn();
            print(`ok ${name}`);
        } catch (err) {
            failures += 1;
            print(`FAIL ${name}: ${err.message ?? err}`);
        }
    }
}

if (ran === 0)
    print('FAIL no tests ran');
if (failures > 0 || ran === 0)
    System.exit(1);
