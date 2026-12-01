#!/usr/bin/env bash
set -euo pipefail

RUNNER_VERSION=2.338.2
RUNNER_SHA256=baebf204307bac6193480852732f0aba2ae97b6c5597c244f4d5558390147c40
POOL_TAG=paneflow-cef-runner
TYPE="${CEF_RUNNER_TYPE:-COMPUTE3-X32C-64G}"
ZONE="${CEF_RUNNER_ZONE:-fr-par-2}"
VOLUME_GB="${CEF_RUNNER_VOLUME_GB:-300}"
IMAGE=ubuntu_noble
SCW="${SCW:-scw}"

usage() {
  cat <<USAGE
usage: cef-runner.sh <command> [options]

Creates and deletes the ephemeral Scaleway instances that build CEF. Each
instance boots Ubuntu 24.04, installs Docker and the GitHub Actions runner
$RUNNER_VERSION (checked against a pinned SHA-256), and runs exactly one job from
a just-in-time runner configuration, so it never holds a token that outlives
that job. The Scaleway CLI reads SCW_ACCESS_KEY, SCW_SECRET_KEY and
SCW_DEFAULT_PROJECT_ID from the environment.

commands:
  cloud-init --jitconfig-file <file>
      print the cloud-init user data of an instance
  create --name <name> --run-tag <tag> --jitconfig-file <file>
      create and start a $TYPE instance in $ZONE with a ${VOLUME_GB} GB block
      volume, tagged $POOL_TAG and <tag>; prints its id
  delete --run-tag <tag>
      delete every instance tagged <tag>, its volumes and its IP
  sweep --older-than-hours <hours>
      delete every instance tagged $POOL_TAG created more than <hours> ago

CEF_RUNNER_TYPE, CEF_RUNNER_ZONE and CEF_RUNNER_VOLUME_GB override the type,
zone and volume size.

examples:
  scripts/cef-runner.sh create --name cef-123-x86_64 --run-tag run-123-1 --jitconfig-file jit.txt
  scripts/cef-runner.sh delete --run-tag run-123-1
  scripts/cef-runner.sh sweep --older-than-hours 8
USAGE
}

fail() {
  echo "::error::cef-runner: $*" >&2
  exit 1
}

cloud_init() {
  local jitconfig_file="$1"
  [[ -s "$jitconfig_file" ]] || fail "$jitconfig_file is missing or empty"
  local jitconfig
  jitconfig="$(tr -d '\n' < "$jitconfig_file")"
  [[ "$jitconfig" =~ ^[A-Za-z0-9+/=]+$ ]] || fail "$jitconfig_file does not hold an encoded just-in-time runner configuration"
  cat <<CLOUD
#cloud-config
package_update: true
packages:
  - docker.io
  - curl
write_files:
  - path: /opt/paneflow/jitconfig
    permissions: "0600"
    owner: root:root
    content: "$jitconfig"
runcmd:
  - - bash
    - -euo
    - pipefail
    - -c
    - |
      useradd --create-home --shell /bin/bash runner
      usermod -aG docker runner
      mkdir -p /opt/actions-runner
      cd /opt/actions-runner
      curl --fail --silent --show-error --location --retry 5 --retry-all-errors --output runner.tar.gz \\
        https://github.com/actions/runner/releases/download/v$RUNNER_VERSION/actions-runner-linux-x64-$RUNNER_VERSION.tar.gz
      echo "$RUNNER_SHA256  runner.tar.gz" | sha256sum --check --strict
      tar -xzf runner.tar.gz
      rm runner.tar.gz
      ./bin/installdependencies.sh
      install -o runner -g runner -m 0600 /opt/paneflow/jitconfig /home/runner/jitconfig
      shred -u /opt/paneflow/jitconfig
      chown -R runner:runner /opt/actions-runner
      sudo -u runner -H bash -c 'cd /opt/actions-runner && ./run.sh --jitconfig "\$(cat /home/runner/jitconfig)"'
CLOUD
}

servers_json() {
  "$SCW" instance server list zone="$ZONE" tags="$POOL_TAG" -o json
}

delete_ids() {
  local id
  for id in "$@"; do
    echo "deleting instance $id"
    "$SCW" instance server delete "$id" zone="$ZONE" with-volumes=all with-ip=true force-shutdown=true
  done
}

command="${1:-}"
[[ -n "$command" ]] || { usage >&2; exit 2; }
shift
NAME=""
RUN_TAG=""
JITCONFIG_FILE=""
OLDER=""
while (($#)); do
  case "$1" in
    --name) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; NAME="$2"; shift 2 ;;
    --run-tag) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; RUN_TAG="$2"; shift 2 ;;
    --jitconfig-file) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; JITCONFIG_FILE="$2"; shift 2 ;;
    --older-than-hours) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; OLDER="$2"; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

case "$command" in
  cloud-init)
    [[ -n "$JITCONFIG_FILE" ]] || { usage >&2; exit 2; }
    cloud_init "$JITCONFIG_FILE"
    ;;
  create)
    [[ -n "$NAME" && -n "$RUN_TAG" && -n "$JITCONFIG_FILE" ]] || { usage >&2; exit 2; }
    [[ "$RUN_TAG" =~ ^[A-Za-z0-9-]+$ ]] || fail "run tag $RUN_TAG must be letters, digits and dashes"
    [[ "$VOLUME_GB" =~ ^[0-9]+$ ]] || fail "CEF_RUNNER_VOLUME_GB is not a number of gigabytes"
    user_data="$(mktemp)"
    trap 'rm -f "$user_data"' EXIT
    cloud_init "$JITCONFIG_FILE" > "$user_data"
    created="$("$SCW" instance server create type="$TYPE" image="$IMAGE" zone="$ZONE" name="$NAME" \
      root-volume="sbs:${VOLUME_GB}GB:15000" tags.0="$POOL_TAG" tags.1="$RUN_TAG" \
      cloud-init="@$user_data" -o json)"
    id="$(jq -r '.id // empty' <<<"$created")"
    [[ -n "$id" ]] || fail "Scaleway did not return the id of $NAME"
    echo "$id"
    ;;
  delete)
    [[ -n "$RUN_TAG" ]] || { usage >&2; exit 2; }
    mapfile -t ids < <(servers_json | jq -r --arg tag "$RUN_TAG" '.[] | select(.tags | index($tag)) | .id')
    ((${#ids[@]})) || { echo "no instance is tagged $RUN_TAG"; exit 0; }
    delete_ids "${ids[@]}"
    ;;
  sweep)
    [[ "$OLDER" =~ ^[0-9]+$ ]] || { usage >&2; exit 2; }
    cutoff="$(date -u -d "-$OLDER hours" +%s)"
    mapfile -t ids < <(servers_json | jq -r --argjson cutoff "$cutoff" \
      '.[] | select((.creation_date | sub("\\.[0-9]+"; "") | sub("\\+00:00$"; "Z") | fromdateiso8601) < $cutoff) | .id')
    ((${#ids[@]})) || { echo "no $POOL_TAG instance is older than $OLDER hours"; exit 0; }
    delete_ids "${ids[@]}"
    ;;
  *)
    usage >&2
    exit 2
    ;;
esac
