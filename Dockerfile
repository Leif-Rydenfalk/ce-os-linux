FROM alpine:3.20
RUN apk add --no-cache python3 sqlite iproute2 ca-certificates
WORKDIR /opt/ce-os
COPY ce-os-ui /opt/ce-os/ce-os-ui
COPY installer /opt/ce-os/installer
COPY datacenter /opt/ce-os/datacenter
RUN chmod +x /opt/ce-os/ce-os-ui/server.py /opt/ce-os/installer/*.sh /opt/ce-os/datacenter/cluster_llm.py
ENV CE_OS_PORT=8080 CE_OS_DATA=/var/lib/ce-os
EXPOSE 8080
CMD ["python3", "/opt/ce-os/ce-os-ui/server.py"]
