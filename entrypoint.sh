#!/bin/bash
set -e

# Same directory as the WORKDIR of development.Dockerfile
cd /usr/src/mairie360

exec cargo watch --poll -w src -w crates -i target -x run
