#!/bin/sh
# Reads changed file paths, one per line, and prints "true" if any of them
# is more than documentation (Markdown, LICENSE files or docs/), else "false".
if grep -vqE '(\.md$|^LICENSE|^docs/)'; then
	echo true
else
	echo false
fi
