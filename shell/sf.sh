#!/bin/bash

sf() {
	case "$1" in
		search|list|ls)
			local dest
			dest="$(command sf "$@")" || return
			if [ -d "$dest" ]; then
				cd "$dest" || return
			elif [ -n "$dest" ]; then
				printf '%s\n' "$dest"
			fi
			;;
		*)
			command sf "$@"
			;;
	esac
}
