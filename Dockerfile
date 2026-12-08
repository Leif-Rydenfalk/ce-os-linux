FROM alpine:3.20
RUN apk add --no-cache python3 sqlite iproute2 ca-certificates
WORKDIR /opt/ce-os
COPY ce-os-ui /opt/ce-os/ce-os-ui
COPY installer /opt/ce-os/installer
COPY datacenter /opt/ce-os/datacenter
COPY laptop /opt/ce-os/laptop
COPY foreman_bridge /opt/ce-os/foreman_bridge
COPY pods /opt/ce-os/pods
COPY cells /opt/ce-os/cells
COPY pxe /opt/ce-os/pxe
RUN chmod +x /opt/ce-os/ce-os-ui/server.py /opt/ce-os/installer/*.sh /opt/ce-os/datacenter/cluster_llm.py /opt/ce-os/laptop/ce_laptop_setup.py /opt/ce-os/pxe/*.sh
ENV CE_OS_PORT=8080 CE_OS_DATA=/var/lib/ce-os
EXPOSE 8080
CMD ["python3", "/opt/ce-os/ce-os-ui/server.py"]
