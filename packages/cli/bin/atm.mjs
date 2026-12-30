#!/usr/bin/env node
import { realpathSync } from 'node:fs';
import { dirname,join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { main } from '../lib/cli.mjs';
try { process.exitCode=await main(join(dirname(realpathSync(fileURLToPath(import.meta.url))),'..'),process.argv.slice(2)); }
catch(error){console.error(`atm: ${error.message}`);process.exitCode=1;}
