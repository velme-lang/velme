#!/usr/bin/env bash
set -euo pipefail

# This account also hosts unrelated projects. Never infer a name or a branch from the checkout.
case "$1" in
  velme-site) directory=website/build ;;
  velme-playground) directory=target/browser-release/site ;;
  *) exit 2 ;;
esac
test -s "$directory/index.html" && test -s "$directory/_headers" || exit 1
wrangler=(.github/release/deploy/node_modules/.bin/wrangler pages)
projects=$("${wrangler[@]}" project list --json)
exists=$(jq -r --arg project "$1" '
  if type != "array" or any(.[]; ((.name // ."Project Name") | type) != "string")
  then error("unexpected Pages project list")
  else any(.[]; (.name // ."Project Name") == $project) end
' <<< "$projects")
if [[ $exists == false ]]; then
  "${wrangler[@]}" project create "$1" --production-branch main
fi
"${wrangler[@]}" deploy "$directory" --project-name "$1" --branch main
