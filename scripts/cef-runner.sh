#!/usr/bin/env bash
set -euo pipefail

RUNNER_VERSION=2.338.2
RUNNER_SHA256=baebf204307bac6193480852732f0aba2ae97b6c5597c244f4d5558390147c40
POOL_TAG=paneflow-cef-runner
DEFAULT_OFFERS="COMPUTE3-X32C-64G@fr-par-2 COMPUTE3-X32C-64G@fr-par-1 COMPUTE3-X32C-64G@nl-ams-1
COMPUTE3-X32C-64G@nl-ams-2 COMPUTE3-X32C-64G@it-mil-1 COMPUTE3-X32C-64G@it-mil-2 COMPUTE3-X32C-64G@it-mil-3
POP2-HC-32C-64G@fr-par-2 POP2-HC-32C-64G@fr-par-1 POP2-HC-32C-64G@nl-ams-1 POP2-HC-32C-64G@nl-ams-2
POP2-HC-32C-64G@nl-ams-3 POP2-HC-32C-64G@it-mil-1 POP2-HC-32C-64G@pl-waw-1 POP2-HC-32C-64G@pl-waw-2
POP2-HC-32C-64G@pl-waw-3"
read -r -d '' -a OFFERS <<<"${CEF_RUNNER_OFFERS:-$DEFAULT_OFFERS}" || true
ZONES=()
for offer in "${OFFERS[@]}"; do
  [[ "$offer" =~ ^[A-Z0-9-]+@[a-z]+-[a-z]+-[0-9]+$ ]] || { echo "::error::cef-runner: offer $offer is not <type>@<zone>" >&2; exit 2; }
  [[ " ${ZONES[*]} " == *" ${offer#*@} "* ]] || ZONES+=("${offer#*@}")
done
TYPE="${OFFERS[0]%@*}"
ZONE="${ZONES[0]}"
VOLUME_GB="${CEF_RUNNER_VOLUME_GB:-300}"
RETRIES="${CEF_RUNNER_RETRIES:-8}"
PAUSE="${CEF_RUNNER_RETRY_SECONDS:-15}"
ATTEMPT_SECONDS="${CEF_RUNNER_ATTEMPT_SECONDS:-300}"
IMAGE=ubuntu_noble
SCW="${SCW:-scw}"

usage() {
  cat <<USAGE
usage: cef-runner.sh <command> [options]

Creates and deletes the ephemeral Scaleway instance that builds CEF for both
Linux targets. It boots Ubuntu 24.04, installs Docker and the GitHub Actions runner
$RUNNER_VERSION (checked against a pinned SHA-256), and runs exactly one job from
a just-in-time runner configuration, so it never holds a token that outlives
that job. Its IPv4 is reserved first, tagged like the instance, and the
instance is created stopped and then started, so a start that fails stops
the run instead of leaving an unreachable instance. The
Scaleway CLI reads SCW_ACCESS_KEY, SCW_SECRET_KEY, SCW_DEFAULT_PROJECT_ID and
SCW_DEFAULT_ORGANIZATION_ID from the environment.

commands:
  cloud-init --jitconfig-file <file>
      print the cloud-init user data of an instance
  create --name <name> --run-tag <tag> --jitconfig-file <file>
      create and start an instance from the first offer that Scaleway has in
      stock and the organization's quota allows, with a ${VOLUME_GB} GB block
      volume and a routed IPv4; the instance, its volume and its IP are
      tagged $POOL_TAG and the run tag; prints its id once it is running
  delete --run-tag <tag>
      delete every instance, volume and IP tagged <tag>, each instance's
      volumes and IP included, then fail if any is left
  sweep --older-than-hours <hours>
      delete every $POOL_TAG instance and detached volume created more than
      <hours> ago and every detached $POOL_TAG IP, then fail if any is left

Every deletion is retried $RETRIES times, $PAUSE seconds apart, each attempt
is cut after $ATTEMPT_SECONDS seconds, and one that fails does not stop the
others.

Offers, as <type>@<zone> in order of preference: 32 vCPU and 64 GB, the
COMPUTE3 offers first, then the POP2-HC ones, in every zone that sells them:
  ${OFFERS[*]}
CEF_RUNNER_OFFERS (space separated) and CEF_RUNNER_VOLUME_GB override the
offers and volume size; delete and sweep cover every zone of the offers;
CEF_RUNNER_RETRIES and CEF_RUNNER_RETRY_SECONDS the
retries, and CEF_RUNNER_ATTEMPT_SECONDS the length of one attempt.

examples:
  scripts/cef-runner.sh create --name cef-123-1 --run-tag run-123-1 --jitconfig-file jit.txt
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
  local out err status=0
  err="$(mktemp)"
  out="$("$SCW" "$@" -o json 2>"$err")" || status=$?
  cat "$err" >&2
  rm -f "$err"
  ((status == 0)) || { printf '%s\n' "$out" >&2; return 1; }
  printf '%s' "$out"
}

is_not_found() {
  grep -qiE 'not[ _]found|cannot find resource|404' <<<"$1"
}

list_servers() {
  scw_json instance server list zone="$ZONE" tags.0="$POOL_TAG"
}

list_volumes() {
  scw_json block volume list zone="$ZONE" tags.0="$POOL_TAG"
}

list_ips() {
  scw_json instance ip list zone="$ZONE" tags.0="$POOL_TAG"
}

delete_ip() {
  local id="$1" attempt out
  for ((attempt = 1; attempt <= RETRIES; attempt++)); do
    echo "deleting IP $id (attempt $attempt of $RETRIES)"
    if out="$(timeout "$ATTEMPT_SECONDS" "$SCW" instance ip delete "$id" zone="$ZONE" 2>&1)" || is_not_found "$out"; then
      return 0
    fi
    printf '%s\n' "$out" >&2
    sleep "$PAUSE"
  done
  echo "::error::cef-runner: IP $id survived $RETRIES deletion attempts" >&2
  return 1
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
  local servers_json="$1" volumes_json="$2" ips_json="$3" server_filter="$4" volume_filter="$5" ip_filter="$6" failed=0 id
  local -a servers volumes ips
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
  mapfile -t ips < <(jq -r "[.[] | select($ip_filter) | .id] | unique | .[]" <<<"$ips_json")
  for id in "${ips[@]}"; do
    delete_ip "$id" || failed=1
  done
  return "$failed"
}

verify_gone() {
  local server_filter="$1" volume_filter="$2" ip_filter="$3" what="$4" servers_json volumes_json ips_json left
  servers_json="$(list_servers)" || fail "cannot list the instances to verify that $what is gone"
  volumes_json="$(list_volumes)" || fail "cannot list the volumes to verify that $what is gone"
  ips_json="$(list_ips)" || fail "cannot list the IPs to verify that $what is gone"
  left="$(jq -r "[.[] | select($server_filter) | .id] | join(\" \")" <<<"$servers_json")"
  [[ -z "$left" ]] || fail "instances of $what are still there: $left"
  left="$(jq -r "[.[] | select($volume_filter) | .id] | join(\" \")" <<<"$volumes_json")"
  [[ -z "$left" ]] || fail "volumes of $what are still there: $left"
  left="$(jq -r "[.[] | select($ip_filter) | .id] | join(\" \")" <<<"$ips_json")"
  [[ -z "$left" ]] || fail "IPs of $what are still there: $left"
}

create_in_zone() {
  local ip ip_id created id volume out state refusal
  echo "creating $NAME in $ZONE" >&2
  ip="$(scw_json instance ip create zone="$ZONE" type=routed_ipv4 tags.0="$POOL_TAG" tags.1="$RUN_TAG")" \
    || fail "Scaleway refused to reserve an IPv4 for $NAME in $ZONE"
  ip_id="$(jq -r '.ip.id // .id // empty' <<<"$ip")"
  [[ -n "$ip_id" ]] || fail "Scaleway did not return the id of the IPv4 of $NAME"
  refusal="$(mktemp)"
  if ! created="$(scw_json instance server create type="$TYPE" image="$IMAGE" zone="$ZONE" name="$NAME" \
    root-volume="sbs:${VOLUME_GB}GB:15000" ip="$ip_id" dynamic-ip-required=false stopped=true \
    tags.0="$POOL_TAG" tags.1="$RUN_TAG" cloud-init="@$user_data" 2>"$refusal")"; then
    cat "$refusal" >&2
    grep -qi 'quota' "$refusal" || { rm -f "$refusal"; fail "Scaleway refused to create $NAME in $ZONE"; }
    rm -f "$refusal"
    echo "::warning::cef-runner: the organization's quota allows no more $TYPE; deleting the IPv4 reserved in $ZONE, then trying the next offer" >&2
    delete_ip "$ip_id" >&2 || fail "could not delete the IPv4 $ip_id in $ZONE; the run's teardown still deletes it"
    return 3
  fi
  cat "$refusal" >&2
  rm -f "$refusal"
  id="$(jq -r '.id // empty' <<<"$created")"
  [[ -n "$id" ]] || fail "Scaleway did not return the id of $NAME"
  for volume in $(jq -r '.volumes[]?.id' <<<"$created"); do
    scw_json block volume update "$volume" zone="$ZONE" \
      tags.0="$POOL_TAG" tags.1="$RUN_TAG" > /dev/null \
      || fail "could not tag volume $volume of $NAME; the run's teardown still deletes it with $id"
  done
  if ! out="$(timeout "$ATTEMPT_SECONDS" "$SCW" instance server start "$id" zone="$ZONE" --wait 2>&1)"; then
    printf '%s\n' "$out" >&2
    grep -qi 'out of stock' <<<"$out" || fail "instance $id ($NAME) did not start in $ZONE"
    echo "::warning::cef-runner: $ZONE has no $TYPE in stock; deleting $id and its IPv4, then trying the next offer" >&2
    delete_server "$id" >&2 || fail "could not delete $id in $ZONE; the run's teardown still deletes it"
    delete_ip "$ip_id" >&2 || fail "could not delete the IPv4 $ip_id in $ZONE; the run's teardown still deletes it"
    return 3
  fi
  state="$(scw_json instance server get "$id" zone="$ZONE")" || fail "cannot read instance $id ($NAME)"
  [[ "$(jq -r '.state // empty' <<<"$state")" == "running" ]] \
    || fail "instance $id ($NAME) is $(jq -r '.state // empty' <<<"$state"), not running"
  jq -e --arg ip "$ip_id" '[.public_ips[]?.id, .public_ip.id?] | index($ip)' <<<"$state" > /dev/null \
    || fail "instance $id ($NAME) does not carry its IPv4 $ip_id"
  echo "$id"
}

sweep_zones() {
  local server_filter="$1" volume_filter="$2" ip_filter="$3" what="$4" servers_json volumes_json ips_json unlisted=""
  for ZONE in "${ZONES[@]}"; do
    if servers_json="$(list_servers)" && volumes_json="$(list_volumes)" && ips_json="$(list_ips)"; then
      remove "$servers_json" "$volumes_json" "$ips_json" "$server_filter" "$volume_filter" "$ip_filter" \
        || echo "::warning::cef-runner: a deletion failed in $ZONE; checking what is left"
    else
      unlisted+=" $ZONE"
    fi
  done
  [[ -z "$unlisted" ]] || fail "cannot list the $POOL_TAG resources in$unlisted"
  for ZONE in "${ZONES[@]}"; do
    verify_gone "$server_filter" "$volume_filter" "$ip_filter" "$what in $ZONE"
  done
  echo "no instance, volume or IP of $what is left in ${ZONES[*]}"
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
[[ "$RETRIES" =~ ^[1-9][0-9]*$ ]] || fail "CEF_RUNNER_RETRIES is not a positive number"
[[ "$PAUSE" =~ ^[0-9]+$ ]] || fail "CEF_RUNNER_RETRY_SECONDS is not a number of seconds"
[[ "$ATTEMPT_SECONDS" =~ ^[1-9][0-9]*$ ]] || fail "CEF_RUNNER_ATTEMPT_SECONDS is not a positive number of seconds"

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
    for offer in "${OFFERS[@]}"; do
      TYPE="${offer%@*}"
      ZONE="${offer#*@}"
      status=0
      id="$(create_in_zone)" || status=$?
      if ((status == 0)); then
        echo "$NAME runs on a $TYPE in $ZONE" >&2
        echo "$id"
        exit 0
      fi
      ((status == 3)) || exit "$status"
    done
    fail "no offer of ${OFFERS[*]} is in stock and within the quota for $NAME"
    ;;
  delete)
    [[ -n "$RUN_TAG" ]] || { usage >&2; exit 2; }
    filter="(.tags // []) | index(\"$RUN_TAG\")"
    sweep_zones "$filter" "$filter" "$filter" "$RUN_TAG"
    ;;
  sweep)
    [[ "$OLDER" =~ ^[0-9]+$ ]] || { usage >&2; exit 2; }
    cutoff="$(date -u -d "-$OLDER hours" +%s)"
    age='(sub("\\.[0-9]+"; "") | sub("(\\+00:00|Z)$"; "Z") | fromdateiso8601)'
    sweep_zones "(.creation_date | $age) < $cutoff" \
      "(.status != \"in_use\") and ((.created_at // .creation_date) | $age) < $cutoff" \
      '(.server == null)' "the $POOL_TAG resources older than $OLDER hours"
    ;;
  *)
    usage >&2
    exit 2
    ;;
esac
