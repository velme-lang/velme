#!/usr/bin/env bash
# Exercise the deployment command with a shared account, no token and no network.
set -euo pipefail
script="$PWD/.github/release/pages.sh"
jq -e '.devDependencies.wrangler == "4.170.0"' .github/release/deploy/package.json >/dev/null
jq -e '.packages["node_modules/wrangler"].version == "4.170.0"' .github/release/deploy/package-lock.json >/dev/null
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
mkdir -p website/build target/browser-release/site
for directory in website/build target/browser-release/site; do
  echo document > "$directory/index.html"
  echo headers > "$directory/_headers"
done

# P8e review 2. Use the locked binary, without installing packages in the credentialed step.
bin=.github/release/deploy/node_modules/.bin
mkdir -p "$bin"
cat > "$bin/wrangler" <<'MOCK'
#!/usr/bin/env bash
set -euo pipefail
[[ $1 == pages ]]
shift
echo "$*" >> calls
if [[ $* == 'project list --json' ]]; then echo "$projects"; fi
MOCK
chmod +x "$bin/wrangler"
npx() { exit 1; }
export -f npx
export projects='[{"name":"velme-site-other"}]'
for project in velme-site velme-playground; do
  directory=website/build
  if [[ $project == velme-playground ]]; then directory=target/browser-release/site; fi
  : > calls
  bash "$script" "$project"
  projects="[{\"name\":\"$project\"}]" bash "$script" "$project"
  diff -u - calls <<EXPECTED
project list --json
project create $project --production-branch main
deploy $directory --project-name $project --branch main
project list --json
deploy $directory --project-name $project --branch main
EXPECTED
done
: > calls
if projects='{}' bash "$script" velme-site 2>/dev/null; then exit 1; fi
if bash "$script" unrelated; then exit 1; fi
[[ $(<calls) == 'project list --json' ]]
echo "Pages command checks passed"
