import System from 'system';

import protocolTests from './protocol.test.js';

const suites = [protocolTests];
let failures = 0;

for (const suite of suites) {
    for (const {name, fn} of suite) {
        try {
            fn();
            print(`ok ${name}`);
        } catch (err) {
            failures += 1;
            print(`FAIL ${name}: ${err.message ?? err}`);
        }
    }
}

if (failures > 0)
    System.exit(1);
