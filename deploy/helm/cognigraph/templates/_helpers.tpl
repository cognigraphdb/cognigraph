{{/*
Expand the name of the chart.
*/}}
{{- define "cognigraph.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
*/}}
{{- define "cognigraph.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{- define "cognigraph.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "cognigraph.labels" -}}
helm.sh/chart: {{ include "cognigraph.chart" . }}
{{ include "cognigraph.selectorLabels" . }}
app.kubernetes.io/version: {{ include "cognigraph.versionLabel" . | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{- define "cognigraph.selectorLabels" -}}
app.kubernetes.io/name: {{ include "cognigraph.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{- define "cognigraph.serverSelectorLabels" -}}
{{ include "cognigraph.selectorLabels" . }}
app.kubernetes.io/component: server
{{- end }}

{{- define "cognigraph.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "cognigraph.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{/*
The published repository for the edition unless one is set: Community and
Enterprise are separate repositories with the same version tags.
*/}}
{{- define "cognigraph.imageRepository" -}}
{{- if .Values.image.repository -}}
{{- .Values.image.repository -}}
{{- else if eq .Values.edition "enterprise" -}}
cognigraph/cognigraph-enterprise
{{- else -}}
cognigraph/cognigraph
{{- end -}}
{{- end }}

{{- define "cognigraph.imageTag" -}}
{{- .Values.image.tag | default .Chart.AppVersion -}}
{{- end }}

{{/*
repository@digest when a digest pins the image, else repository:tag.
*/}}
{{- define "cognigraph.image" -}}
{{- if .Values.image.digest -}}
{{- printf "%s@%s" (include "cognigraph.imageRepository" .) .Values.image.digest -}}
{{- else -}}
{{- printf "%s:%s" (include "cognigraph.imageRepository" .) (include "cognigraph.imageTag" .) -}}
{{- end -}}
{{- end }}

{{/*
The version label: the tag without any "@digest", cut to the 63 characters a
label value may hold and trimmed to start and end with a letter or digit. A
Docker tag holds only characters a label value allows.
*/}}
{{- define "cognigraph.versionLabel" -}}
{{- include "cognigraph.imageTag" . | splitList "@" | first | trunc 63 | trimAll "-_." -}}
{{- end }}

{{/*
Name of the Secret holding admin-password, host-admin-password, jwt-secret.
*/}}
{{- define "cognigraph.authSecretName" -}}
{{- if .Values.auth.existingSecret }}
{{- .Values.auth.existingSecret }}
{{- else }}
{{- printf "%s-auth" (include "cognigraph.fullname" .) }}
{{- end }}
{{- end }}

{{/*
Validate the values that must not be wrong silently.
*/}}
{{- define "cognigraph.validate" -}}
{{- if and .Values.image.digest (not (regexMatch "^sha256:[0-9a-f]{64}$" (toString .Values.image.digest))) }}
{{- fail "cognigraph: image.digest must be sha256: followed by 64 lowercase hexadecimal digits." }}
{{- end }}
{{- if not (has .Values.edition (list "community" "enterprise")) }}
{{- fail "cognigraph: edition must be community or enterprise." }}
{{- end }}
{{- if and (eq .Values.edition "community") (or .Values.enterprise.multiTenant .Values.enterprise.governanceRootPublicKey .Values.enterprise.artifactCas.existingClaim) }}
{{- fail "cognigraph: enterprise_feature_required: these settings require edition=enterprise and an Enterprise image." }}
{{- end }}
{{- range $key, $_ := .Values.podLabels }}
{{- if or (hasPrefix "app.kubernetes.io/" $key) (eq $key "helm.sh/chart") }}
{{- fail "cognigraph: podLabels must not override chart identity labels." }}
{{- end }}
{{- end }}
{{- if (.Values.backup | default dict).enabled }}
{{- fail "cognigraph: the chart no longer runs a backup CronJob. Schedule `cognigraph export --out FILE` from the CogniGraph image with an admin token, or snapshot the data volume; see the chart README." }}
{{- end }}
{{- if ne (toString .Values.replicaCount) "1" }}
{{- fail "cognigraph: replicaCount must be 1. The Native backend is a single-writer store; read replicas are not implemented." }}
{{- end }}
{{- if and .Values.auth.enabled (not .Values.auth.existingSecret) (or (not .Values.auth.adminPassword) (not .Values.auth.hostAdminPassword) (not .Values.auth.jwtSecret)) }}
{{- fail "cognigraph: auth.enabled=true requires auth.adminPassword, auth.hostAdminPassword and auth.jwtSecret, or auth.existingSecret with keys admin-password, host-admin-password, jwt-secret." }}
{{- end }}
{{- if and .Values.auth.enabled .Values.metrics.serviceMonitor.enabled (not (.Values.metrics.serviceMonitor.bearerTokenSecret | default dict).name) }}
{{- fail "cognigraph: with auth.enabled, /metrics needs an Admin API token (the host administrator's in multi-tenant mode): set metrics.serviceMonitor.bearerTokenSecret.name (and .key) to a Secret holding one." }}
{{- end }}
{{- if and (eq .Values.storage.mode "paged") (ne .Values.storage.vectorMode "sidecar") }}
{{- fail "cognigraph: storage.mode=paged requires storage.vectorMode=sidecar." }}
{{- end }}
{{- if and (include "cognigraph.given" .Values.storage.cacheBytes) (ne .Values.storage.mode "paged") }}
{{- fail "cognigraph: storage.cacheBytes has no effect unless storage.mode=paged; the server refuses it." }}
{{- end }}
{{- if and .Values.enterprise.multiTenant (eq .Values.server.queryCache.backend "persistent") }}
{{- fail "cognigraph: server.queryCache.backend=persistent has no effect with enterprise.multiTenant: each tenant's query cache is kept in memory; the server refuses it." }}
{{- end }}
{{- end }}

{{/*
A whole number for the environment, in plain digits. Helm reads numbers from
a values file as floats and prints 1000000 as "1e+06", which the server
refuses (and used to read as "no limit"). Fails on anything that is not a
non-negative whole number instead of rounding it. Call with (list name value).
*/}}
{{/*
Whether an optional value was given. Unlike a template truth test, 0 and
false count as given; only an absent value (null) and "" do not.
*/}}
{{- define "cognigraph.given" -}}
{{- if not (or (kindIs "invalid" .) (and (kindIs "string" .) (eq . ""))) -}}true{{- end -}}
{{- end }}

{{- define "cognigraph.whole" -}}
{{- $name := index . 0 -}}
{{- $value := index . 1 -}}
{{- if kindIs "string" $value -}}
{{- if not (regexMatch "^[0-9]+$" $value) -}}
{{- fail (printf "cognigraph: %s must be a whole number in plain digits, got %q." $name $value) -}}
{{- end -}}
{{- $value -}}
{{- else if or (kindIs "float64" $value) (kindIs "int64" $value) (kindIs "int" $value) -}}
{{- $whole := int64 $value -}}
{{- if or (lt $whole 0) (ne (float64 $whole) (float64 $value)) -}}
{{- fail (printf "cognigraph: %s must be a whole number in plain digits, got %v." $name $value) -}}
{{- end -}}
{{- $whole -}}
{{- else -}}
{{- fail (printf "cognigraph: %s must be a whole number in plain digits." $name) -}}
{{- end -}}
{{- end }}

{{/*
A boolean for the environment: exactly true or false. A quoted "false" is a
non-empty string, which a template condition reads as true while the server
reads it as false. Call with (list name value).
*/}}
{{- define "cognigraph.flag" -}}
{{- $name := index . 0 -}}
{{- $value := index . 1 -}}
{{- if not (kindIs "bool" $value) -}}
{{- fail (printf "cognigraph: %s must be the boolean true or false, not a quoted string or a number." $name) -}}
{{- end -}}
{{- $value -}}
{{- end }}
