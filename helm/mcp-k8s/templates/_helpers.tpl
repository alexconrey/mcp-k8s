{{/*
Expand the name of the chart.
*/}}
{{- define "mcp-k8s.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
*/}}
{{- define "mcp-k8s.fullname" -}}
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

{{/*
Create chart name and version as used by the chart label.
*/}}
{{- define "mcp-k8s.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Common labels.
*/}}
{{- define "mcp-k8s.labels" -}}
helm.sh/chart: {{ include "mcp-k8s.chart" . }}
{{ include "mcp-k8s.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{/*
Selector labels.
*/}}
{{- define "mcp-k8s.selectorLabels" -}}
app.kubernetes.io/name: {{ include "mcp-k8s.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{/*
"true" unless extraEnv or otel.extraEnv set POD_NAME themselves: the chart
sets it otherwise, and a duplicate env name fails server-side apply.
*/}}
{{- define "mcp-k8s.setPodName" -}}
{{- $set := true }}
{{- range concat (.Values.extraEnv | default list) ((.Values.otel | default dict).extraEnv | default list) }}
{{- if eq (toString .name) "POD_NAME" }}
{{- $set = false }}
{{- end }}
{{- end }}
{{- if $set }}true{{ end }}
{{- end }}

{{/*
Create the name of the service account to use.
*/}}
{{- define "mcp-k8s.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "mcp-k8s.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}
