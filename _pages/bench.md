---
layout: bench
title: Benchmarks
permalink: /bench/
---
Results for each change to the `main` branch of [Portal](https://github.com/landhb/portal). Speeds are in MB/s, where 1 MB is 1,000,000 bytes.

**How to read them.** The benchmarks run on GitHub's shared machines, which differ from run to run, so small changes mean nothing. There are no results between April 2022 and December 2026. Machines and compilers changed in between, so a jump across that gap is not a change in Portal's speed.

- **Send** and **receive** leave out the network: they read or write a file, and encrypt or decrypt it.
- **Transfer through a relay** sends 100 MB with the sender, the relay and the receiver all on one machine.
- **Handshake** is the time for both sides to agree on a key and confirm it, without a relay.
- **Binary size** is a release build without debug symbols.
