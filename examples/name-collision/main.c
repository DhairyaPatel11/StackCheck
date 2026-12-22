/* Minimal entry point so the example links without a vendor SDK.
 * It is analysed, never flashed. */

unsigned sensor_task(unsigned sample);
unsigned telemetry_task(unsigned value);

volatile unsigned sink;

void Reset_Handler(void)
{
    for (;;) {
        sink = sensor_task(sink);
        sink = telemetry_task(sink);
    }
}
