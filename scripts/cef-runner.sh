#!/usr/bin/env bash
set -euo pipefail

RUNNER_VERSION=2.338.2
RUNNER_SHA256=baebf204307bac6193480852732f0aba2ae97b6c5597c244f4d5558390147c40
POOL_TAG=paneflow-cef-runner
TYPE="${CEF_RUNNER_TYPE:-COMPUTE3-X32C-64G}"
ZONE="${CEF_RUNNER_ZONE:-fr-par-2}"
VOLUME_GB="${CEF_RUNNER_VOLUME_GB:-300}"
RETRIES="${CEF_RUNNER_RETRIES:-8}"
PAUSE="${CEF_RUNNER_RETRY_SECONDS:-15}"
ATTEMPT_SECONDS="${CEF_RUNNER_ATTEMPT_SECONDS:-300}"
IMAGE=ubuntu_noble
SCW="${SCW:-scw}"

usage() {
  cat <<USAGE
usage: cef-runner.sh <command> [options]

Creates and deletes the ephemeral Scaleway instances that build CEF. Each
instance boots Ubuntu 24.04, installs Docker and the GitHub Actions runner
$RUNNER_VERSION (checked against a pinned SHA-256), and runs exactly one job from
a just-in-time runner configuration, so it never holds a token that outlives
that job. It has a dynamic public IP, so no flexible IP outlives it. The
Scaleway CLI reads SCW_ACCESS_KEY, SCW_SECRET_KEY, SCW_DEFAULT_PROJECT_ID and
SCW_DEFAULT_ORGANIZATION_ID from the environment.

commands:
  cloud-init --jitconfig-file <file>
      print the cloud-init user data of an instance
  create --name <name> --run-tag <tag> --tag <tag> --jitconfig-file <file>
      create and start a $TYPE instance in $ZONE with a ${VOLUME_GB} GB block
      volume; the instance and its volume are tagged $POOL_TAG, the run tag
      and the second tag; prints its id
  delete --run-tag <tag>
      delete every instance and volume tagged <tag> (a run tag or a second
      tag), each instance's volumes included, then fail if any is left
  sweep --older-than-hours <hours>
      delete every $POOL_TAG instance and detached volume created more than
      <hours> ago, then fail if any is left

Every deletion is retried $RETRIES times, $PAUSE seconds apart, each attempt
is cut after $ATTEMPT_SECONDS seconds, and one that fails does not stop the
others.

CEF_RUNNER_TYPE, CEF_RUNNER_ZONE and CEF_RUNNER_VOLUME_GB override the type,
zone and volume size; CEF_RUNNER_RETRIES and CEF_RUNNER_RETRY_SECONDS the
retries, and CEF_RUNNER_ATTEMPT_SECONDS the length of one attempt.

examples:
  scripts/cef-runner.sh create --name cef-123-x86_64 --run-tag run-123-1 --tag run-123-1-x86_64 --jitconfig-file jit.txt
  scripts/cef-runner.sh delete --run-tag run-123-1-x86_64
  scripts/cef-runner.sh delete --run-tag run-123-1
  scripts/cef-runner.sh sweep --older-than-hours 7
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

scw_json() {
  local out
  if ! out="$("$SCW" "$@" -o json 2>&1)"; then
    printf '%s\n' "$out" >&2
    return 1
  fi
  printf '%s' "$out"
}

is_not_found() {
  grep -qiE 'not[ _]found|is not found|404' <<<"$1"
}

list_servers() {
  scw_json instance server list zone="$ZONE" tags.0="$POOL_TAG"
}

list_volumes() {
  scw_json block volume list zone="$ZONE" tags.0="$POOL_TAG"
}

delete_server() {
  local id="$1" attempt out
  for ((attempt = 1; attempt <= RETRIES; attempt++)); do
    echo "deleting instance $id (attempt $attempt of $RETRIES)"
    if out="$(timeout "$ATTEMPT_SECONDS" "$SCW" instance server delete "$id" zone="$ZONE" with-volumes=all with-ip=true force-shutdown=true --wait 2>&1)"; then
      return 0
    fi
    if is_not_found "$out"; then
      return 0
    fi
    printf '%s\n' "$out" >&2
    sleep "$PAUSE"
  done
  echo "::error::cef-runner: instance $id survived $RETRIES deletion attempts" >&2
  return 1
}

delete_volume() {
  local id="$1" attempt out status
  for ((attempt = 1; attempt <= RETRIES; attempt++)); do
    if ! out="$("$SCW" block volume get "$id" zone="$ZONE" -o json 2>&1)"; then
      is_not_found "$out" && return 0
      printf '%s\n' "$out" >&2
      sleep "$PAUSE"
      continue
    fi
    status="$(jq -r '.status // empty' <<<"$out")"
    if [[ "$status" == "in_use" ]]; then
      echo "volume $id is still attached, waiting (attempt $attempt of $RETRIES)"
      sleep "$PAUSE"
      continue
    fi
    echo "deleting volume $id (attempt $attempt of $RETRIES)"
    if out="$(timeout "$ATTEMPT_SECONDS" "$SCW" block volume delete "$id" zone="$ZONE" 2>&1)" || is_not_found "$out"; then
      return 0
    fi
    printf '%s\n' "$out" >&2
    sleep "$PAUSE"
  done
  echo "::error::cef-runner: volume $id survived $RETRIES deletion attempts" >&2
  return 1
}

remove() {
  local servers_json="$1" volumes_json="$2" server_filter="$3" volume_filter="$4" failed=0 id
  local -a servers volumes
  mapfile -t servers < <(jq -r "[.[] | select($server_filter) | .id] | unique | .[]" <<<"$servers_json")
  mapfile -t volumes < <(
    jq -r "[.[] | select($server_filter) | .volumes[]?.id] | .[]" <<<"$servers_json"
    jq -r "[.[] | select($volume_filter) | .id] | .[]" <<<"$volumes_json"
  )
  for id in "${servers[@]}"; do
    delete_server "$id" || failed=1
  done
  for id in $(printf '%s\n' "${volumes[@]}" | sort -u); do
    delete_volume "$id" || failed=1
  done
  return "$failed"
}

verify_gone() {
  local server_filter="$1" volume_filter="$2" what="$3" servers_json volumes_json left
  servers_json="$(list_servers)" || fail "cannot list the instances to verify that $what is gone"
  volumes_json="$(list_volumes)" || fail "cannot list the volumes to verify that $what is gone"
  left="$(jq -r "[.[] | select($server_filter) | .id] | join(\" \")" <<<"$servers_json")"
  [[ -z "$left" ]] || fail "instances of $what are still there: $left"
  left="$(jq -r "[.[] | select($volume_filter) | .id] | join(\" \")" <<<"$volumes_json")"
  [[ -z "$left" ]] || fail "volumes of $what are still there: $left"
  echo "no instance or volume of $what is left"
}

command="${1:-}"
[[ -n "$command" ]] || { usage >&2; exit 2; }
shift
NAME=""
RUN_TAG=""
EXTRA_TAG=""
JITCONFIG_FILE=""
OLDER=""
while (($#)); do
  case "$1" in
    --name) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; NAME="$2"; shift 2 ;;
    --run-tag) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; RUN_TAG="$2"; shift 2 ;;
    --tag) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; EXTRA_TAG="$2"; shift 2 ;;
    --jitconfig-file) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; JITCONFIG_FILE="$2"; shift 2 ;;
    --older-than-hours) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; OLDER="$2"; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done
[[ "$RETRIES" =~ ^[1-9][0-9]*$ ]] || fail "CEF_RUNNER_RETRIES is not a positive number"
[[ "$PAUSE" =~ ^[0-9]+$ ]] || fail "CEF_RUNNER_RETRY_SECONDS is not a number of seconds"
[[ "$ATTEMPT_SECONDS" =~ ^[1-9][0-9]*$ ]] || fail "CEF_RUNNER_ATTEMPT_SECONDS is not a positive number of seconds"

case "$command" in
  cloud-init)
    [[ -n "$JITCONFIG_FILE" ]] || { usage >&2; exit 2; }
    cloud_init "$JITCONFIG_FILE"
    ;;
  create)
    [[ -n "$NAME" && -n "$RUN_TAG" && -n "$EXTRA_TAG" && -n "$JITCONFIG_FILE" ]] || { usage >&2; exit 2; }
    [[ "$RUN_TAG" =~ ^[A-Za-z0-9-]+$ ]] || fail "run tag $RUN_TAG must be letters, digits and dashes"
    [[ "$EXTRA_TAG" =~ ^[A-Za-z0-9_-]+$ ]] || fail "tag $EXTRA_TAG must be letters, digits, underscores and dashes"
    [[ "$VOLUME_GB" =~ ^[0-9]+$ ]] || fail "CEF_RUNNER_VOLUME_GB is not a number of gigabytes"
    user_data="$(mktemp)"
    trap 'rm -f "$user_data"' EXIT
    cloud_init "$JITCONFIG_FILE" > "$user_data"
    created="$(scw_json instance server create type="$TYPE" image="$IMAGE" zone="$ZONE" name="$NAME" \
      root-volume="sbs:${VOLUME_GB}GB:15000" ip=dynamic \
      tags.0="$POOL_TAG" tags.1="$RUN_TAG" tags.2="$EXTRA_TAG" cloud-init="@$user_data")" \
      || fail "Scaleway refused to create $NAME"
    id="$(jq -r '.id // empty' <<<"$created")"
    [[ -n "$id" ]] || fail "Scaleway did not return the id of $NAME"
    for volume in $(jq -r '.volumes[]?.id' <<<"$created"); do
      scw_json block volume update "$volume" zone="$ZONE" \
        tags.0="$POOL_TAG" tags.1="$RUN_TAG" tags.2="$EXTRA_TAG" > /dev/null \
        || fail "could not tag volume $volume of $NAME; the run's teardown still deletes it with $id"
    done
    echo "$id"
    ;;
  delete)
    [[ -n "$RUN_TAG" ]] || { usage >&2; exit 2; }
    filter="(.tags // []) | index(\"$RUN_TAG\")"
    servers_json="$(list_servers)" || fail "cannot list the $POOL_TAG instances"
    volumes_json="$(list_volumes)" || fail "cannot list the $POOL_TAG volumes"
    remove "$servers_json" "$volumes_json" "$filter" "$filter" || echo "::warning::cef-runner: a deletion failed; checking what is left"
    verify_gone "$filter" "$filter" "$RUN_TAG"
    ;;
  sweep)
    [[ "$OLDER" =~ ^[0-9]+$ ]] || { usage >&2; exit 2; }
    cutoff="$(date -u -d "-$OLDER hours" +%s)"
    age='(sub("\\.[0-9]+"; "") | sub("(\\+00:00|Z)$"; "Z") | fromdateiso8601)'
    server_filter="(.creation_date | $age) < $cutoff"
    volume_filter="(.status != \"in_use\") and ((.created_at // .creation_date) | $age) < $cutoff"
    servers_json="$(list_servers)" || fail "cannot list the $POOL_TAG instances"
    volumes_json="$(list_volumes)" || fail "cannot list the $POOL_TAG volumes"
    remove "$servers_json" "$volumes_json" "$server_filter" "$volume_filter" || echo "::warning::cef-runner: a deletion failed; checking what is left"
    verify_gone "$server_filter" "$volume_filter" "the $POOL_TAG resources older than $OLDER hours"
    ;;
  *)
    usage >&2
    exit 2
    ;;
esac
