#!/bin/bash

sf() {
	case "$1" in
		search|list|ls|coaccess)
			local dest
			dest="$(command sf "$@")" || return
			if [ -d "$dest" ]; then
				builtin cd "$dest" || return
			elif [ -n "$dest" ]; then
				printf '%s\n' "$dest"
			fi
			;;
		*)
			command sf "$@"
			;;
	esac
}
