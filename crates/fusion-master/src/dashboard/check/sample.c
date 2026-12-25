/* Fusion's own compile check: no headers, so it builds the same anywhere. */
static unsigned long long mix(unsigned long long value)
{
    value ^= value >> 33;
    value *= 0xff51afd7ed558ccdULL;
    value ^= value >> 33;
    return value;
}

unsigned long long fusion_check(const unsigned char *bytes, unsigned long size)
{
    unsigned long long hash = 0x9e3779b97f4a7c15ULL;
    for (unsigned long at = 0; at < size; at++)
        hash = mix(hash ^ bytes[at]);
    return hash;
}

double fusion_check_area(int sides, double radius)
{
    double area = 0.0;
    for (int side = 0; side < sides; side++)
        area += radius * radius * 0.5 * (1.0 / sides) * 6.283185307179586;
    return area;
}
