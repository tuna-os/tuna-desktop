# For runa/extensions and runa/marks. Makes $dir/tree from $root: the same, but with none of this
# repository's own manifests, which would come before those that start stand-ins. $manifests is where
# those go.
mkdir -p "$dir/tree/scripts/lib" "$dir/tree/share/tuna/extensions"
cp "$root/scripts/tuna-agent" "$dir/tree/scripts/"
cp -r "$root/scripts/lib/tuna_agent" "$dir/tree/scripts/lib/"
for file in "$root"/scripts/lib/*; do
    [ -e "$dir/tree/scripts/lib/${file##*/}" ] || ln -s "$file" "$dir/tree/scripts/lib/"
done
for file in "$root"/share/*; do
    [ "${file##*/}" = tuna ] || ln -s "$file" "$dir/tree/share/"
done
for file in "$root"/share/tuna/*; do
    [ "${file##*/}" = extensions ] || ln -s "$file" "$dir/tree/share/tuna/"
done
# Ohio's extensions, which the proofs run (scripts/tuna-ohio-extensions).
"$root/scripts/tuna-ohio-extensions" --fetch
ports=$root/target/ohio-extensions/extensions
ln -s "$ports/share/tuna/extensions/icons" "$dir/tree/share/tuna/extensions/icons"
manifests=$dir/tree/share/tuna/extensions
